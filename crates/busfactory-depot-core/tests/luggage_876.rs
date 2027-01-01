#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command;

use busfactory_depot_core::luggage::{pack, PackOptions, Packed};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn packed_repo_with_npmrc(npmrc: &str) -> Packed {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join("package.json"), "{}\n").unwrap();
    fs::write(repo.join(".npmrc"), npmrc).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "first"]);
    pack(
        &repo,
        &tmp.path().join("a.tar.zst"),
        &PackOptions::default(),
    )
    .unwrap()
}

fn has(packed: &Packed, path: &str) -> bool {
    packed.manifest.entries.iter().any(|e| e.path == path)
}

const REFERENCES_ONLY: &str = "@acme:registry=https://npm.acme.example/\n//npm.acme.example/:_authToken=${PV_NPM_TOKEN?}\nregistry=https://registry.npmjs.org/\n";

#[test]
fn a_tracked_npmrc_that_only_names_environment_variables_arrives_876() {
    let packed = packed_repo_with_npmrc(REFERENCES_ONLY);
    assert!(has(&packed, ".npmrc"), "{:?}", packed.excluded);
    assert!(packed.excluded.is_empty(), "{:?}", packed.excluded);
}

#[test]
fn a_plain_reference_without_the_question_mark_arrives_too_876() {
    let packed = packed_repo_with_npmrc("//npm.acme.example/:_authToken=${TOKEN}\n");
    assert!(has(&packed, ".npmrc"), "{:?}", packed.excluded);
}

#[test]
fn a_real_token_in_an_npmrc_is_still_left_out_876() {
    let packed = packed_repo_with_npmrc("//npm.acme.example/:_authToken=npm_abcdef0123456789\n");
    assert!(!has(&packed, ".npmrc"));
    assert_eq!(packed.excluded, [".npmrc"]);
}

#[test]
fn one_literal_token_among_references_leaves_the_whole_file_out_876() {
    let packed = packed_repo_with_npmrc(
        "//a.example/:_authToken=${A_TOKEN}\n//b.example/:_authToken=npm_abcdef0123456789\n",
    );
    assert!(!has(&packed, ".npmrc"));
}

#[test]
fn a_reference_stuck_to_a_literal_is_still_a_literal_876() {
    let packed = packed_repo_with_npmrc("//a.example/:_authToken=abc${A_TOKEN}\n");
    assert!(!has(&packed, ".npmrc"));
}

#[test]
fn a_password_or_basic_auth_value_must_be_a_reference_too_876() {
    for line in [
        "//a.example/:_password=aHVudGVyMg==\n",
        "//a.example/:_auth=dXNlcjpwYXNz\n",
        "registry=https://user:pass@a.example/\n",
    ] {
        let packed = packed_repo_with_npmrc(line);
        assert!(!has(&packed, ".npmrc"), "{line}");
    }
}

#[test]
fn other_secret_files_are_not_opened_up_by_the_npmrc_rule_876() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join(".env"), "TOKEN=${TOKEN}\n").unwrap();
    fs::write(repo.join(".netrc"), "password ${PASSWORD}\n").unwrap();
    fs::write(repo.join("key.pem"), "${KEY}\n").unwrap();
    git(&repo, &["add", "-A", "-f"]);
    git(&repo, &["commit", "-qm", "first"]);
    let packed = pack(
        &repo,
        &tmp.path().join("a.tar.zst"),
        &PackOptions::default(),
    )
    .unwrap();
    assert!(
        packed.manifest.entries.is_empty(),
        "{:?}",
        packed.manifest.entries
    );
}

#[test]
fn a_plain_directory_with_three_files_arrives_with_three_876() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    fs::create_dir_all(tree.join("sub")).unwrap();
    for name in ["a", "b", "sub/c"] {
        fs::write(tree.join(name), name).unwrap();
    }
    let packed = pack(
        &tree,
        &tmp.path().join("a.tar.zst"),
        &PackOptions::default(),
    )
    .unwrap();
    assert_eq!(packed.manifest.entries.len(), 3);
}

mod adversarial {
    use super::*;
    use busfactory_depot_core::luggage::{EntryKind, LuggageLimits};

    fn repo_with(npmrc: &str, exclude: &[String]) -> Packed {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        fs::write(repo.join("package.json"), "{}\n").unwrap();
        fs::write(repo.join(".npmrc"), npmrc).unwrap();
        git(&repo, &["add", "-A", "-f"]);
        git(&repo, &["commit", "-qm", "first"]);
        let options = PackOptions {
            exclude,
            ..PackOptions::default()
        };
        pack(&repo, &tmp.path().join("a.tar.zst"), &options).unwrap()
    }

    fn kept(npmrc: &str) -> bool {
        repo_with(npmrc, &[])
            .manifest
            .entries
            .iter()
            .any(|e| e.path == ".npmrc")
    }

    macro_rules! out {
        ($name:ident, $text:expr) => {
            #[test]
            fn $name() {
                assert!(!kept($text), "uploaded: {:?}", $text);
            }
        };
    }

    out!(
        rv_hash_comment_with_literal,
        "# //r.example/:_authToken=npm_REALTOKEN0123456789\n//r.example/:_authToken=${T}\n"
    );
    out!(
        rv_semicolon_comment_with_literal,
        "; _authToken=npm_REALTOKEN0123456789\n"
    );
    out!(
        rv_bare_token_line,
        "//r.example/:_authToken=${T}\nnpm_REALTOKEN0123456789abcdef\n"
    );
    out!(
        rv_space_instead_of_equals,
        "//r.example/:_authToken npm_REALTOKEN0123456789\n"
    );
    out!(
        rv_lone_cr_separators,
        "registry=https://r.example/\r//r.example/:_authToken=npm_REALTOKEN0123456789\r"
    );
    out!(
        rv_crlf_literal,
        "//r.example/:_authToken=npm_REALTOKEN0123456789\r\n"
    );
    out!(
        rv_bom_literal,
        "\u{feff}//r.example/:_authToken=npm_REALTOKEN0123456789\n"
    );
    out!(
        rv_upper_key,
        "//r.example/:_AUTHTOKEN=npm_REALTOKEN0123456789\n"
    );
    out!(
        rv_whitespace,
        "   //r.example/:_authToken   =   npm_REALTOKEN0123456789   \n"
    );
    out!(
        rv_quoted_literal,
        "//r.example/:_authToken=\"npm_REALTOKEN0123456789\"\n"
    );
    out!(rv_dollar_no_braces, "//r.example/:_authToken=$T\n");
    out!(
        rv_reference_then_literal,
        "//r.example/:_authToken=${T}npm_REAL\n"
    );
    out!(
        rv_literal_then_reference,
        "//r.example/:_authToken=npm_REAL${T}\n"
    );
    out!(rv_double_close, "//r.example/:_authToken=${T}}\n");
    out!(rv_unclosed, "//r.example/:_authToken=${T\n");
    out!(
        rv_inline_comment_literal,
        "//r.example/:_authToken=${T} ; npm_REALTOKEN0123456789\n"
    );
    out!(rv_auth_base64, "//r.example/:_auth=dXNlcjpwYXNzd29yZA==\n");
    out!(rv_password, "//r.example/:_password=aHVudGVyMg==\n");
    out!(rv_npm_token_key, "npm_token=npm_REALTOKEN0123456789\n");
    out!(
        rv_scope_registry_userinfo,
        "@acme:registry=https://user:hunter2@npm.acme.example/\n"
    );
    out!(
        rv_proxy_userinfo,
        "https-proxy=http://user:hunter2@proxy.example:8080/\n"
    );
    out!(
        rv_query_token,
        "registry=https://r.example/?token=npm_REALTOKEN0123456789\n"
    );
    out!(
        rv_schemeless_userinfo,
        "proxy=user:hunter2@proxy.example:8080\n"
    );
    out!(
        rv_userinfo_in_key,
        "//user:hunter2@r.example/:always-auth=true\n"
    );
    out!(
        rv_unknown_key_github_pat,
        "GITHUB_PAT=ghp_REALTOKEN0123456789abcdefABCDEF\n"
    );
    out!(
        rv_section_then_literal,
        "[//r.example/]\n_authToken=npm_REALTOKEN0123456789\n"
    );
    out!(rv_key_literal, "key=-----BEGIN PRIVATE KEY-----MIIE\n");
    out!(
        rv_prefix_under_an_innocent_key,
        "foo=ghp_REALTOKEN0123456789abcdefABCDEF\n"
    );
    out!(
        rv_npm_prefix_under_an_innocent_key,
        "registry-note=npm_REALTOKEN0123456789\n"
    );
    out!(
        rv_github_pat_in_a_comment_free_value,
        "foo=github_pat_11ABCDEFG0123456789\n"
    );
    out!(rv_glpat_value, "foo=glpat-REALTOKEN0123456789\n");
    out!(rv_credential_word_in_comment, "# the _authToken is npm_x\n");
    out!(rv_at_sign_in_comment, "# mail me at a@b.example\n");

    #[test]
    fn rv_control_always_auth_true_is_kept() {
        assert!(kept(
            "always-auth=true\n//r.example/:_authToken=${NPM_TOKEN}\n"
        ));
    }

    #[test]
    fn rv_control_crlf_reference_is_kept() {
        assert!(kept("//r.example/:_authToken=${NPM_TOKEN}\r\n"));
    }

    #[test]
    fn rv_explicit_client_exclude_of_npmrc_wins() {
        let exclude = vec![".npmrc".to_string()];
        let packed = repo_with("//r.example/:_authToken=${NPM_TOKEN}\n", &exclude);
        assert!(
            !packed.manifest.entries.iter().any(|e| e.path == ".npmrc"),
            "explicit exclude ignored"
        );
    }

    #[test]
    fn rv_explicit_client_exclude_glob_of_npmrc_wins() {
        let exclude = vec!["**/.npmrc".to_string()];
        let packed = repo_with("//r.example/:_authToken=${NPM_TOKEN}\n", &exclude);
        assert!(
            !packed.manifest.entries.iter().any(|e| e.path == ".npmrc"),
            "explicit exclude ignored"
        );
    }

    fn plain_tree() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("tree");
        fs::create_dir_all(tree.join(".ssh")).unwrap();
        fs::create_dir_all(tree.join(".aws")).unwrap();
        fs::create_dir_all(tree.join("sub")).unwrap();
        fs::write(tree.join("ok.txt"), "ok").unwrap();
        fs::write(tree.join(".env"), "A=1").unwrap();
        fs::write(tree.join(".npmrc"), "//r.example/:_authToken=npm_REAL\n").unwrap();
        fs::write(tree.join("id_rsa"), "x").unwrap();
        fs::write(tree.join("sub/server.pem"), "x").unwrap();
        fs::write(tree.join(".git-credentials"), "https://u:p@h").unwrap();
        fs::write(tree.join(".ssh/config"), "x").unwrap();
        fs::write(tree.join(".aws/credentials"), "x").unwrap();
        fs::write(tree.join("sub/.netrc"), "x").unwrap();
        (tmp, tree)
    }

    #[test]
    fn rv_no_git_walk_keeps_secret_patterns() {
        let (tmp, tree) = plain_tree();
        let options = PackOptions {
            no_git: true,
            ..PackOptions::default()
        };
        let packed = pack(&tree, &tmp.path().join("a.tar.zst"), &options).unwrap();
        let paths: Vec<&str> = packed
            .manifest
            .entries
            .iter()
            .map(|e| e.path.as_str())
            .collect();
        assert_eq!(paths, ["ok.txt"], "excluded {:?}", packed.excluded);
    }

    #[test]
    fn rv_no_git_walk_inside_a_real_repo_keeps_gitignore_and_skips_dot_git() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        fs::write(repo.join(".gitignore"), "secret.txt\n").unwrap();
        fs::write(repo.join("secret.txt"), "s").unwrap();
        fs::write(repo.join("a"), "a").unwrap();
        let options = PackOptions {
            no_git: true,
            ..PackOptions::default()
        };
        let packed = pack(&repo, &tmp.path().join("a.tar.zst"), &options).unwrap();
        let paths: Vec<&str> = packed
            .manifest
            .entries
            .iter()
            .map(|e| e.path.as_str())
            .collect();
        assert_eq!(paths, [".gitignore", "a"]);
    }

    #[test]
    fn rv_no_git_walk_does_not_follow_a_symlink_out_of_the_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret"), "TOPSECRET").unwrap();
        let tree = tmp.path().join("tree");
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("a"), "a").unwrap();
        std::os::unix::fs::symlink(&outside, tree.join("dirlink")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), tree.join("filelink")).unwrap();
        let options = PackOptions {
            no_git: true,
            ..PackOptions::default()
        };
        match pack(&tree, &tmp.path().join("a.tar.zst"), &options) {
            Ok(packed) => {
                for e in &packed.manifest.entries {
                    assert!(
                        !e.path.starts_with("dirlink/"),
                        "walked through a link: {}",
                        e.path
                    );
                    if e.path == "filelink" {
                        assert!(
                            matches!(e.kind, EntryKind::Symlink { .. }),
                            "link content packed"
                        );
                    }
                }
            }
            Err(_) => {}
        }
    }

    #[test]
    fn rv_no_git_walk_respects_the_entry_cap() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("tree");
        fs::create_dir(&tree).unwrap();
        for n in 0..50 {
            fs::write(tree.join(format!("f{n}")), "x").unwrap();
        }
        let options = PackOptions {
            no_git: true,
            limits: LuggageLimits {
                max_bytes: 1 << 30,
                max_entries: 10,
            },
            ..PackOptions::default()
        };
        assert!(pack(&tree, &tmp.path().join("a.tar.zst"), &options).is_err());
    }

    #[test]
    fn rv_unreadable_git_marker_refuses_without_the_flag_and_packs_with_it() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".git"), "gitdir: /nonexistent/elsewhere\n").unwrap();
        let tree = tmp.path().join("plain");
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("a"), "a").unwrap();
        let out = tempfile::tempdir().unwrap();
        assert!(pack(
            &tree,
            &out.path().join("a.tar.zst"),
            &PackOptions::default()
        )
        .is_err());
        let options = PackOptions {
            no_git: true,
            ..PackOptions::default()
        };
        let packed = pack(&tree, &out.path().join("b.tar.zst"), &options).unwrap();
        assert_eq!(packed.manifest.entries.len(), 1);
    }

    #[test]
    fn rv_control_plain_comment_blank_and_section_lines_are_kept() {
        assert!(kept(
            "# our registry\n\n[global]\nregistry=https://r.example/\nignore-scripts=true\n"
        ));
    }
}
