// git-sprig - materialize git repositories and submodules as plain files, without their history
// Copyright (C) 2026  Anton Zhukharev <ancieg@altlinux.org>
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program.  If not, see <https://www.gnu.org/licenses/>.

use std::path::Path;

use crate::common::*;

/// Entries git would never write must be refused before the destination is touched.
#[test]
fn hostile_tree_entries_are_refused() {
    type Craft = fn(&Path) -> String;
    let cases: [(&str, Craft, &str); 5] = [
        (
            ".git directory",
            |dir| {
                let config = hash_object(dir, "[core]\n");
                let inner =
                    git_with_input(dir, &["mktree"], &format!("100644 blob {config}\tconfig\n"));
                format!("040000 tree {inner}\t.git\n")
            },
            "would write into a .git directory",
        ),
        (
            "traversal",
            |dir| format!("100644 blob {}\t..\n", hash_object(dir, "x\n")),
            "is a directory traversal",
        ),
        (
            "8.3 short name",
            |dir| format!("100644 blob {}\tGIT~1\n", hash_object(dir, "x\n")),
            "would write into a .git directory",
        ),
        (
            "trailing space",
            |dir| format!("100644 blob {}\t.git \n", hash_object(dir, "x\n")),
            "would write into a .git directory",
        ),
        (
            "symlinked .gitmodules",
            |dir| {
                format!(
                    "120000 blob {}\t.gitmodules\n",
                    hash_object(dir, "/etc/passwd")
                )
            },
            "which git never allows for .gitmodules",
        ),
    ];

    for (label, craft, expected) in cases {
        for mode in [None, Some("--raw")] {
            let root = tempfile::tempdir().unwrap();
            let sup = crafted_superproject(root.path(), |dir| {
                format!(
                    "100644 blob {}\tok.txt\n{}",
                    hash_object(dir, "ok\n"),
                    craft(dir)
                )
            });
            let out = root.path().join("out");
            write(&out, "vendor/sub/previous.txt", "previous");

            let extra: Vec<&str> = mode.into_iter().collect();
            let run = plant(&sup, &out, &extra);

            let context = format!("{label} with {mode:?}:\n{}", run.stderr);
            assert!(!run.ok, "accepted {context}");
            assert!(run.stderr.contains(expected), "wrong message for {context}");
            assert_eq!(
                read(&out.join("vendor/sub/previous.txt")),
                "previous",
                "{context}"
            );
            assert!(!out.join("vendor/sub/ok.txt").exists(), "{context}");
            assert_eq!(
                leftovers(&out.join("vendor")),
                Vec::<String>::new(),
                "{context}"
            );
        }
    }
}

#[test]
fn top_level_submodule_cannot_escape_through_a_work_tree_symlink() {
    let root = tempfile::tempdir().unwrap();
    let child = root.path().join("child");
    init_repo(&child);
    write(&child, "hello.txt", "attacker-controlled\n");
    let commit = commit_all(&child, "child");

    let sup = root.path().join("super");
    init_repo(&sup);
    write(
        &sup,
        ".gitmodules",
        &format!(
            "[submodule \"hooks\"]\n\tpath = vendor/hooks\n\turl = {}\n",
            child.display()
        ),
    );
    git(&sup, &["add", ".gitmodules"]);
    git(
        &sup,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{commit},vendor/hooks"),
        ],
    );
    git(&sup, &["commit", "-q", "-m", "pin hooks"]);
    git(&sup, &["branch", "evil"]);
    assert!(git(&sup, &["ls-tree", "evil", "vendor/hooks"]).starts_with("160000 commit "));

    git(&sup, &["update-index", "--force-remove", "vendor/hooks"]);
    std::fs::remove_file(sup.join(".gitmodules")).unwrap();
    symlink(&sup, "vendor", ".git");
    commit_all(&sup, "replace the mount parent with a symlink");

    let clone = root.path().join("clone");
    git(
        root.path(),
        &["clone", "-q", sup.to_str().unwrap(), "clone"],
    );
    write(&clone, ".git/hooks/keep", "untouched\n");
    assert!(git(&clone, &["ls-tree", "origin/evil", "vendor/hooks"]).starts_with("160000 commit "));

    for extra in [
        &["-b", "origin/evil"][..],
        &["-b", "origin/evil", "--force"][..],
    ] {
        let run = plant(&clone, &clone, extra);
        run.assert_failed()
            .assert_says("is not a directory, refusing to write below it");
        assert_eq!(read(&clone.join(".git/hooks/keep")), "untouched\n");
        assert!(!clone.join(".git/hooks/hello.txt").exists());
        assert!(
            std::fs::symlink_metadata(clone.join("vendor"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(leftovers(&clone.join(".git")), Vec::<String>::new());
    }
}

/// A directory `a` holding a submodule, then a symlink also named `a`: without
/// the duplicate check the submodule would be written through the symlink.
#[test]
fn a_duplicate_name_cannot_redirect_a_nested_submodule() {
    for mode in [None, Some("--raw")] {
        let root = tempfile::tempdir().unwrap();
        let victim = root.path().join("victim");
        std::fs::create_dir_all(&victim).unwrap();

        let nested = root.path().join("remotes/nested");
        init_repo(&nested);
        write(&nested, "dir/f.txt", "escaped\n");
        let nested_commit = commit_all(&nested, "nested");

        let sup = crafted_superproject_with_tree(root.path(), |dir| {
            let gitmodules = hash_object(
                dir,
                &format!(
                    "[submodule \"b\"]\n\tpath = a/b\n\turl = {}\n",
                    nested.display()
                ),
            );
            let inner = git_with_input(
                dir,
                &["mktree", "--missing"],
                &format!("160000 commit {nested_commit}\tb\n"),
            );
            let link = hash_object(dir, victim.to_str().unwrap());

            let mut tree = Vec::new();
            for (mode, name, id) in [
                ("100644", ".gitmodules", &gitmodules),
                ("40000", "a", &inner),
                ("120000", "a", &link),
            ] {
                tree.extend_from_slice(format!("{mode} {name}\0").as_bytes());
                tree.extend(hex_to_bytes(id));
            }
            git_with_bytes(
                dir,
                &["hash-object", "-t", "tree", "-w", "--literally", "--stdin"],
                &tree,
            )
        });

        let out = root.path().join("out");
        let extra: Vec<&str> = mode.into_iter().collect();
        let run = plant(&sup, &out, &extra);

        let context = format!("with {mode:?}:\n{}", run.stderr);
        assert!(!run.ok, "accepted a duplicate name {context}");
        assert!(run.stderr.contains("twice"), "wrong message {context}");
        assert_eq!(
            std::fs::read_dir(&victim).unwrap().count(),
            0,
            "escaped {context}"
        );
        assert_eq!(
            leftovers(&out.join("vendor")),
            Vec::<String>::new(),
            "{context}"
        );
    }
}
