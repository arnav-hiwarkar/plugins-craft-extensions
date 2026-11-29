use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output};

const WASM: &[u8] = include_bytes!("fixtures/shared.wasm");
const UNPUBLISHED: &str = "--allow-unpublished";

fn invoke(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_craft-ext")).current_dir(dir).args(args).output().unwrap()
}

fn succeeds(dir: &Path, args: &[&str]) -> String {
    let output = invoke(dir, args);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_new_standalone_plugin_packs_only_manifest_files_in_sorted_order() {
    let temp = tempfile::tempdir().unwrap();
    succeeds(temp.path(), &["new", "soft-glow", UNPUBLISHED]);
    let project = temp.path().join("soft-glow");
    let cargo = fs::read_to_string(project.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("[workspace]"));
    let lib = fs::read_to_string(project.join("src/lib.rs")).unwrap();
    assert!(lib.contains("params! {") && lib.contains("Settings::read(cx)"));
    let wasm = project.join("plugin.wasm");
    fs::write(&wasm, WASM).unwrap();
    fs::create_dir(project.join("docs")).unwrap();
    fs::write(project.join("docs/help.md"), "# Help").unwrap();
    fs::write(project.join("CHANGES.md"), "Initial release").unwrap();
    fs::write(project.join("en.json"), "{}").unwrap();
    let manifest_path = project.join("plugin.json");
    let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["api"], 3);
    manifest["help"] = "docs/help.md".into();
    manifest["changes"] = "CHANGES.md".into();
    manifest["strings"] = serde_json::json!({"en": "en.json"});
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    succeeds(temp.path(), &["pack", "soft-glow"]);
    let file = project.join("com.example.soft-glow-0.1.0.craftplugin");
    let first = fs::read(&file).unwrap();
    succeeds(&project, &["pack"]);
    assert_eq!(fs::read(&file).unwrap(), first);

    fs::remove_file(&wasm).unwrap();
    assert!(!invoke(&project, &["pack"]).status.success());
    assert_eq!(fs::read(&file).unwrap(), first);

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(first)).unwrap();
    assert_eq!(
        archive.file_names_raw().collect::<Vec<_>>(),
        ["CHANGES.md", "docs/help.md", "en.json", "plugin.json", "plugin.wasm"].map(str::as_bytes)
    );
    let mut entry = archive.by_name("plugin.wasm").unwrap();
    assert_eq!(entry.last_modified(), Some(zip::DateTime::default()));
    let mut packed = Vec::new();
    entry.read_to_end(&mut packed).unwrap();
    assert_eq!(packed, WASM);
}

#[test]
fn a_packed_plugin_carries_its_assets_folder() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), r#"{"id":"test.shared","name":"Shared","version":"1.0.0","api":3,"entry":{"wasm":"shared.wasm"}}"#);
    fs::create_dir_all(dir.path().join("assets/models")).unwrap();
    fs::write(dir.path().join("assets/models/gem.obj"), "v 0 0 0").unwrap();
    fs::write(dir.path().join("assets/note.txt"), "gem").unwrap();
    fs::write(dir.path().join("unlisted.txt"), "left out").unwrap();
    succeeds(dir.path(), &["pack"]);
    let file = fs::File::open(dir.path().join("test.shared-1.0.0.craftplugin")).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    assert_eq!(
        archive.file_names_raw().collect::<Vec<_>>(),
        ["assets/models/gem.obj", "assets/note.txt", "plugin.json", "shared.wasm"].map(str::as_bytes)
    );
    let mut packed = String::new();
    archive.by_name("assets/models/gem.obj").unwrap().read_to_string(&mut packed).unwrap();
    assert_eq!(packed, "v 0 0 0");
}

#[test]
fn new_pins_the_sdk_rev() {
    let temp = tempfile::tempdir().unwrap();
    succeeds(temp.path(), &["new", "soft-glow", UNPUBLISHED]);
    let output = Command::new("git").current_dir(env!("CARGO_MANIFEST_DIR")).args(["rev-parse", "HEAD"]).output().unwrap();
    let head = String::from_utf8(output.stdout).unwrap();
    let head = head.trim();
    let cargo = fs::read_to_string(temp.path().join("soft-glow/Cargo.toml")).unwrap();
    assert!(cargo.contains(&format!("craft-plugin = {{ git = \"{KIT}\", rev = \"{head}\" }}")), "{cargo}");
    assert_eq!(succeeds(temp.path(), &["pin", "--check", "soft-glow"]), format!("pinned to {KIT} at {head}\n"));
}

fn git(dir: &Path, args: &[&str]) -> String {
    let own = ["user.name=kit", "user.email=kit@example.com", "commit.gpgsign=false", "core.hooksPath=/dev/null"];
    let output = Command::new("git").current_dir(dir).args(own.iter().flat_map(|set| ["-c", set])).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn refused(output: Output, needle: &str) {
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success() && error.contains(needle) && error.contains(UNPUBLISHED), "{error}");
}

#[test]
fn new_records_its_commit_only_when_the_kit_checkout_is_clean_and_pushed() {
    let dir = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    git(dir.path(), &["clone", "--quiet", "--shared", source.to_str().unwrap(), "kit"]);
    let kit = dir.path().join("kit");
    git(&kit, &["remote", "remove", "origin"]);
    let new = |name: &str| invoke(dir.path(), &["new", name, "--kit", "kit"]);

    refused(new("unpushed"), "is not on any remote branch");
    assert!(!dir.path().join("unpushed").exists());
    git(&kit, &["update-ref", "refs/remotes/origin/plugins", "HEAD"]);
    succeeds(dir.path(), &["new", "pushed", "--kit", "kit"]);
    fs::write(kit.join("untracked.rs"), "").unwrap();
    refused(new("dirty"), "has uncommitted changes");
    assert!(!dir.path().join("dirty").exists());
    succeeds(dir.path(), &["new", "waived", "--kit", "kit", UNPUBLISHED]);

    git(dir.path(), &["init", "--quiet", "other"]);
    refused(invoke(dir.path(), &["new", "elsewhere", "--kit", "other"]), "is not in the kit checkout");
}

#[test]
fn pin_writes_a_commit_only_when_the_kit_checkout_is_clean_and_pushed() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "--quiet", "kit"]);
    let kit = dir.path().join("kit");
    let commit = |message: &str| {
        git(&kit, &["commit", "--quiet", "--allow-empty", "-m", message]);
        git(&kit, &["rev-parse", "HEAD"])
    };
    let (first, second) = (commit("first"), commit("second"));
    let app = dir.path().join("app");
    pinned_tree(&app, REV);
    let manifest = || fs::read_to_string(app.join("Cargo.toml")).unwrap();
    let before = manifest();
    let pin = |rev: &str| invoke(dir.path(), &["pin", rev, "app", "--kit", "kit"]);

    refused(pin(&second), "is not on any remote branch");
    git(&kit, &["update-ref", "refs/remotes/origin/plugins", &first]);
    refused(pin(&second), "is not on any remote branch");
    write(&kit.join("scratch.txt"), "");
    refused(pin(&first), "has uncommitted changes");
    assert_eq!(manifest(), before, "a refused pin rewrites nothing");

    write(&kit.join(".cargo-ok"), "");
    refused(pin(&first), "cannot show that");
    assert!(pin(&second).status.success(), "Cargo's checkout of a commit it fetched needs no remote branch");
    assert!(manifest().contains(&second));
}

fn with_simd(module: &[u8]) -> Vec<u8> {
    let mut section = vec![15];
    section.extend_from_slice(b"target_features\x01+\x07simd128");
    let mut module = module.to_vec();
    module.push(0);
    module.push(u8::try_from(section.len()).unwrap());
    module.extend_from_slice(&section);
    module
}

fn fixture(dir: &Path, manifest: &str) {
    fs::write(dir.join("plugin.json"), manifest).unwrap();
    fs::write(dir.join("shared.wasm"), with_simd(WASM)).unwrap();
}

#[test]
fn check_describes_wasm_and_renders_a_frame_from_the_host_fixture() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), r#"{"id":"test.shared","name":"Shared","version":"1.0.0","api":3,"entry":{"wasm":"shared.wasm"}}"#);
    assert_eq!(succeeds(dir.path(), &["check"]), "no fixtures: smoke render only\nChecked test.shared and rendered 1 effect(s).\n");
    let output = invoke(dir.path(), &["check", "--bless"]);
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("fixture compare: no fixtures to bless"), "{error}");
    fs::write(dir.path().join("shared.wasm"), WASM).unwrap();
    let output = invoke(dir.path(), &["check"]);
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("plugin `test.shared`, bundle, load: `shared.wasm` was built without simd128"), "{error}");
    fs::write(dir.path().join("shared.wasm"), b"broken wasm").unwrap();
    let output = invoke(dir.path(), &["check"]);
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("plugin `test.shared`, bundle, load:"), "{error}");
}

#[test]
fn check_warns_about_the_placeholder_id_new_writes_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let warned = |id: &str| {
        let manifest = format!(
            r#"{{"id":"{id}","name":"Shared","version":"1.0.0","description":"d","license":"MIT","api":3,"entry":{{"wasm":"shared.wasm"}}}}"#
        );
        fixture(dir.path(), &manifest);
        let output = invoke(dir.path(), &["check"]);
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{error}");
        error
    };
    assert_eq!(
        warned("com.example.shared"),
        "warning: plugin id `com.example.shared` is the placeholder `craft-ext new` writes; give it your own before publishing\n"
    );
    assert_eq!(warned("com.examples.shared"), "");
}

#[test]
fn check_reports_a_broken_manifest() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), r#"{"id":"invalid plugin","name":"Shared","version":"1.0.0","api":3,"entry":{"wasm":"shared.wasm"}}"#);
    let output = invoke(dir.path(), &["check"]);
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("plugin `invalid plugin`, bundle, manifest:") && error.contains("plugin.json"), "{error}");
}

#[cfg(unix)]
#[test]
fn build_packages_the_wasm_artifact_reported_by_cargo() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    succeeds(dir.path(), &["new", "tint", UNPUBLISHED]);
    let project = dir.path().join("tint");
    let artifact = dir.path().join("non-default-target").join("tint.wasm");
    fs::create_dir(artifact.parent().unwrap()).unwrap();
    fs::write(&artifact, b"test artifact").unwrap();

    let report = dir.path().join("artifact.json");
    fs::write(
        &report,
        serde_json::json!({
            "reason": "compiler-artifact",
            "manifest_path": project.join("Cargo.toml"),
            "filenames": [&artifact]
        })
        .to_string()
            + "\n",
    )
    .unwrap();
    let cargo = dir.path().join("cargo");
    fs::write(&cargo, r#"#!/bin/sh
test "$1|$2|$3|$4|$5|$6|$7" = "build|--target|wasm32-unknown-unknown|--release|--lib|--message-format=json-render-diagnostics|--manifest-path" || exit 2
test "$8" = "$PWD/Cargo.toml" || exit 3
case "$CARGO_ENCODED_RUSTFLAGS" in *target-feature=+simd128,*) ;; *) exit 4 ;; esac
cat "$CRAFT_EXT_TEST_CARGO_REPORT"
"#).unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_craft-ext"))
        .current_dir(&project)
        .arg("build")
        .env("CARGO", &cargo)
        .env("CRAFT_EXT_TEST_CARGO_REPORT", &report)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(fs::read(project.join("plugin.wasm")).unwrap(), b"test artifact");
    let file = fs::File::open(project.join("com.example.tint-0.1.0.craftplugin")).unwrap();
    let mut bundle = zip::ZipArchive::new(file).unwrap();
    let mut payload = Vec::new();
    bundle.by_name("plugin.wasm").unwrap().read_to_end(&mut payload).unwrap();
    assert_eq!(payload, b"test artifact");
}

#[test]
fn check_compares_named_fixtures_and_bless_replaces_the_expected_image() {
    use craft_plugin_host::testing::Picture;

    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), r#"{"id":"test.shared","name":"Shared","version":"1.0.0","api":3,"entry":{"wasm":"shared.wasm"}}"#);
    let folder = dir.path().join("fixtures/white");
    let input = Picture { width: 1, height: 1, pixels: vec![[1.0; 4]] };
    input.save(&folder.join("input.png")).unwrap();
    let config = folder.join("params.json");
    fs::write(&config, r#"{"effect":"peek","tolerance":1}"#).unwrap();
    let expected = folder.join("expected.png");
    let slightly_darker = Picture { pixels: vec![[254.0 / 255.0, 1.0, 1.0, 1.0]], ..input.clone() };
    slightly_darker.save(&expected).unwrap();
    assert!(succeeds(dir.path(), &["check"]).contains("1 fixture passed\n"));

    fs::write(&config, r#"{"effect":"peek"}"#).unwrap();
    let output = invoke(dir.path(), &["check"]);
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(error.lines().count(), 1, "{error}");
    assert!(error.contains("plugin `test.shared`, effect `peek` fixture `white`, fixture compare: 1 pixels differ by more than 0/255"), "{error}");
    let actual = folder.join("actual.png");
    let diff = folder.join("diff.png");
    assert_eq!(Picture::open(&actual).unwrap().rgba8(), [255, 255, 255, 255]);
    assert_eq!(Picture::open(&diff).unwrap().rgba8(), [255, 0, 0, 255]);
    assert_eq!(Picture::open(&expected).unwrap().rgba8(), [254, 255, 255, 255]);

    succeeds(dir.path(), &["check", "--bless"]);
    assert_eq!(Picture::open(&expected).unwrap().rgba8(), [255, 255, 255, 255]);
    assert!(!actual.exists() && !diff.exists());
    succeeds(dir.path(), &["check"]);

    fs::write(config, r#"{"effect":"peek","params":{"missing":42}}"#).unwrap();
    let output = invoke(dir.path(), &["check"]);
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("plugin `test.shared`, effect `peek` fixture `white`, layout:"), "{error}");
    assert!(error.contains("no parameter `missing`"), "{error}");
}

#[cfg(unix)]
#[test]
fn check_rejects_symlinked_fixture_directories_and_baselines() {
    use std::os::unix::fs::symlink;

    use craft_plugin_host::testing::Picture;

    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), r#"{"id":"test.shared","name":"Shared","version":"1.0.0","api":3,"entry":{"wasm":"shared.wasm"}}"#);
    let root = dir.path().join("fixtures");
    fs::create_dir(&root).unwrap();
    let folder = root.join("white");
    symlink(dir.path(), &folder).unwrap();
    for args in [&["check"][..], &["check", "--bless"]] {
        let output = invoke(dir.path(), args);
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("fixture compare:") && error.contains("white is a symlink"), "{error}");
    }
    fs::remove_file(&folder).unwrap();
    let input = Picture { width: 1, height: 1, pixels: vec![[1.0; 4]] };
    input.save(&folder.join("input.png")).unwrap();
    fs::write(folder.join("params.json"), r#"{"effect":"peek"}"#).unwrap();
    input.save(&folder.join("golden.png")).unwrap();
    let expected = folder.join("expected.png");
    symlink("golden.png", &expected).unwrap();
    for args in [&["check"][..], &["check", "--bless"]] {
        let output = invoke(dir.path(), args);
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("fixture compare:") && error.contains("expected.png is a symlink"), "{error}");
        assert_eq!(fs::read_link(&expected).unwrap(), Path::new("golden.png"));
    }
}

const KIT: &str = "https://github.com/arnav-hiwarkar/plugins-craft-extensions";
const REV: &str = "0123456789abcdef0123456789abcdef01234567";
const NEXT: &str = "89abcdef0123456789abcdef0123456789abcdef";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn kit_tree(root: &Path, url: &str, pin: &str, lock: &str) {
    write(
        &root.join("Cargo.toml"),
        &format!("[workspace]\n\n[workspace.dependencies]\ncraft-plugin = {{ git = \"{url}\", {pin} }}\nserde = \"1\"\n"),
    );
    write(&root.join("crates/app/Cargo.toml"), "[package]\nname = \"app\"\n\n[dependencies]\ncraft-plugin.workspace = true\n");
    write(
        &root.join("plugins/glow/Cargo.toml"),
        &format!(
            "[package]\nname = \"glow\"\n\n[dependencies.craft-plugin]\ngit = \"{url}\"\n{pin}\n\n[target.'cfg(unix)'.dev-dependencies]\nhost = {{ package = \"craft-plugin-host\", git = \"{url}\", {pin}, features = [\"testing\"] }}\n"
        ),
    );
    write(&root.join("plugins/glow/target/debug/Cargo.toml"), "[dependencies]\ncraft-plugin = { git = \"elsewhere\", branch = \"main\" }\n");
    write(
        &root.join("Cargo.lock"),
        &format!(
            "version = 4\n\n[[package]]\nname = \"craft-plugin\"\nversion = \"0.1.0\"\nsource = \"git+{url}?{lock}\"\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
        ),
    );
}

fn pinned_tree(root: &Path, rev: &str) {
    kit_tree(root, KIT, &format!("rev = \"{rev}\""), &format!("rev={rev}#{rev}"));
}

fn check_fails(dir: &Path, args: &[&str], needle: &str) {
    let output = invoke(dir, args);
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains(needle), "{error}");
}

#[test]
fn a_tree_pinned_by_one_rev_passes() {
    let dir = tempfile::tempdir().unwrap();
    pinned_tree(dir.path(), REV);
    assert_eq!(succeeds(dir.path(), &["pin", "--check"]), format!("pinned to {KIT} at {REV}\n"));
    assert_eq!(succeeds(dir.path(), &["pin", REV, UNPUBLISHED]), "");
}

#[test]
fn pin_check_names_an_unreadable_manifest() {
    let dir = tempfile::tempdir().unwrap();
    pinned_tree(dir.path(), REV);
    write(&dir.path().join("xtask/templates/Cargo.toml"), "[dependencies]\ncraft-plugin = { {{kit}} }\n");
    let manifest = fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();
    check_fails(dir.path(), &["pin", "--check"], "xtask/templates/Cargo.toml: not valid TOML");
    check_fails(dir.path(), &["pin", NEXT, UNPUBLISHED], "xtask/templates/Cargo.toml: not valid TOML");
    assert_eq!(fs::read_to_string(dir.path().join("Cargo.toml")).unwrap(), manifest, "nothing is rewritten");
}

#[test]
fn a_branch_pin_fails() {
    let dir = tempfile::tempdir().unwrap();
    kit_tree(dir.path(), KIT, "branch = \"kit\"", &format!("branch=kit#{REV}"));
    check_fails(dir.path(), &["pin", "--check", "."], "craft-plugin uses branch");
    kit_tree(dir.path(), KIT, "tag = \"v1\"", &format!("tag=v1#{REV}"));
    check_fails(dir.path(), &["pin", "--check"], "craft-plugin uses tag");
    write(&dir.path().join("Cargo.toml"), &format!("[workspace.dependencies]\ncraft-plugin = {{ git = \"{KIT}\" }}\n"));
    check_fails(dir.path(), &["pin", "--check"], "craft-plugin has no rev");
}

#[test]
fn a_craft_libs_url_fails() {
    let dir = tempfile::tempdir().unwrap();
    let libs = "https://github.com/arnav-hiwarkar/craft-libs-plugin-beta";
    kit_tree(dir.path(), libs, &format!("rev = \"{REV}\""), &format!("rev={REV}#{REV}"));
    check_fails(dir.path(), &["pin", "--check"], &format!("kit crate from {libs}"));
}

#[test]
fn the_old_beta_url_fails() {
    let dir = tempfile::tempdir().unwrap();
    let beta = "https://github.com/arnav-hiwarkar/craft-extensions-plugin-beta";
    kit_tree(dir.path(), beta, &format!("rev = \"{REV}\""), &format!("rev={REV}#{REV}"));
    check_fails(dir.path(), &["pin", "--check"], &format!("kit crate from {beta}; move it to {KIT}"));
}

#[test]
fn a_rev_that_is_not_a_commit_fails() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("Cargo.toml"), &format!("[dependencies]\ncraft-plugin = {{ git = \"{KIT}\", rev = \"unknown\" }}\n"));
    check_fails(dir.path(), &["pin", "--check"], "craft-plugin rev `unknown` is not a full 40-character lowercase hex commit");
}

#[test]
fn a_lock_at_another_rev_fails() {
    let dir = tempfile::tempdir().unwrap();
    kit_tree(dir.path(), KIT, &format!("rev = \"{REV}\""), &format!("rev={NEXT}#{NEXT}"));
    check_fails(dir.path(), &["pin", "--check"], &format!("Cargo.lock: rev {NEXT} differs from {REV}"));
}

#[test]
fn two_roots_with_different_revs_fail() {
    let dir = tempfile::tempdir().unwrap();
    let (ec, launcher) = (dir.path().join("ec"), dir.path().join("launcher"));
    pinned_tree(&ec, REV);
    pinned_tree(&launcher, NEXT);
    succeeds(dir.path(), &["pin", "--check", "ec"]);
    succeeds(dir.path(), &["pin", "--check", "launcher"]);
    check_fails(dir.path(), &["pin", "--check", "ec", "launcher"], &format!("rev {NEXT} differs from {REV}"));
    pinned_tree(&launcher, REV);
    succeeds(dir.path(), &["pin", "--check", "ec", "launcher"]);
}

#[test]
fn pin_leaves_a_manifest_without_kit_crates_untouched() {
    let dir = tempfile::tempdir().unwrap();
    pinned_tree(dir.path(), REV);
    let other = "[package]\r\nname = \"svg\"\r\n\r\n[dependencies]\r\nserde   = { version = \"1\" }  # kept\r\ncraft-svg = { workspace = true }\r\n";
    write(&dir.path().join("crates/svg/Cargo.toml"), other);
    let printed = succeeds(dir.path(), &["pin", NEXT, UNPUBLISHED]);
    assert!(!printed.contains("svg"), "{printed}");
    assert_eq!(fs::read(dir.path().join("crates/svg/Cargo.toml")).unwrap(), other.as_bytes());
}

#[test]
fn pin_keeps_crlf_line_endings() {
    let dir = tempfile::tempdir().unwrap();
    let before = [
        "[dependencies]",
        "craft-plugin   = { git = 'https://example.com/old', branch = \"kit\", features = [\"a\"] }  # kept",
        "craft-ext-core.git = \"{KIT}\"",
        "craft-ext-store = { git = \"{KIT}\", rev = \"{REV}\", tag = \"v1\" }",
        "",
        "[dependencies.craft-plugin-host]",
        "git = \"{KIT}\"",
        "default-features = false",
        "",
    ];
    let after = [
        "[dependencies]",
        "craft-plugin   = { git = '{KIT}', rev = \"{NEXT}\", features = [\"a\"] }  # kept",
        "craft-ext-core.git = \"{KIT}\"",
        "craft-ext-core.rev = \"{NEXT}\"",
        "craft-ext-store = { git = \"{KIT}\", rev = \"{NEXT}\" }",
        "",
        "[dependencies.craft-plugin-host]",
        "git = \"{KIT}\"",
        "rev = \"{NEXT}\"",
        "default-features = false",
        "",
    ];
    let filled = |lines: &[&str]| lines.join("\r\n").replace("{KIT}", KIT).replace("{REV}", REV).replace("{NEXT}", NEXT);
    let manifest = dir.path().join("Cargo.toml");
    write(&manifest, &filled(&before));
    assert_eq!(succeeds(dir.path(), &["pin", NEXT, UNPUBLISHED]), "rewrote ./Cargo.toml\n");
    assert_eq!(fs::read_to_string(&manifest).unwrap(), filled(&after));
    assert_eq!(succeeds(dir.path(), &["pin", "--check"]), format!("pinned to {KIT} at {NEXT}\n"));
    assert_eq!(succeeds(dir.path(), &["pin", NEXT, UNPUBLISHED]), "");
}

#[test]
fn bump_rewrites_every_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let libs = "https://github.com/arnav-hiwarkar/craft-libs-plugin-beta";
    kit_tree(dir.path(), libs, "branch = \"kit\"", &format!("branch=kit#{REV}"));
    let app = fs::read_to_string(dir.path().join("crates/app/Cargo.toml")).unwrap();
    let ignored = fs::read_to_string(dir.path().join("plugins/glow/target/debug/Cargo.toml")).unwrap();
    let printed = succeeds(dir.path(), &["pin", NEXT, UNPUBLISHED]);
    assert!(printed.contains("rewrote ./Cargo.toml\n") && printed.contains("rewrote ./plugins/glow/Cargo.toml\n"), "{printed}");
    assert!(printed.contains(&format!("./Cargo.lock: run `cargo update -p craft-plugin --precise {NEXT}` in .")), "{printed}");
    let root = fs::read_to_string(dir.path().join("Cargo.toml")).unwrap();
    assert!(root.contains(&format!("craft-plugin = {{ git = \"{KIT}\", rev = \"{NEXT}\" }}\nserde = \"1\"\n")), "{root}");
    let glow = fs::read_to_string(dir.path().join("plugins/glow/Cargo.toml")).unwrap();
    assert!(glow.contains(&format!("[dependencies.craft-plugin]\ngit = \"{KIT}\"\nrev = \"{NEXT}\"\n")), "{glow}");
    assert!(glow.contains(&format!("package = \"craft-plugin-host\", git = \"{KIT}\", rev = \"{NEXT}\", features = [\"testing\"]")), "{glow}");
    assert_eq!(fs::read_to_string(dir.path().join("crates/app/Cargo.toml")).unwrap(), app);
    assert_eq!(fs::read_to_string(dir.path().join("plugins/glow/target/debug/Cargo.toml")).unwrap(), ignored);
    check_fails(dir.path(), &["pin", "--check"], "Cargo.lock: craft-plugin is locked by branch=kit");
    write(
        &dir.path().join("Cargo.lock"),
        &format!("version = 4\n\n[[package]]\nname = \"craft-plugin\"\nsource = \"git+{KIT}?rev={NEXT}#{NEXT}\"\n"),
    );
    assert_eq!(succeeds(dir.path(), &["pin", "--check"]), format!("pinned to {KIT} at {NEXT}\n"));
    assert_eq!(succeeds(dir.path(), &["pin", NEXT, UNPUBLISHED]), "");
    check_fails(dir.path(), &["pin", "abc"], "a full 40-character lowercase hex commit");
}

const LEVEL_PLUGIN: &str = r#"use craft_plugin::prelude::*;

struct Level;

impl Effect for Level {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("level", "Level", "Test")
            .param(Param::slider("level", "Level", 0.0, 0.0..=1.0))
            .param(Param::layer("other", "Other"))
            .time_dependent()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> Result<()> {
        let blue = cx.layer("other").map_or(0.0, |image| image.at(0, 0)[2]);
        let drawn = [cx.f("level") as f32, (cx.time.unwrap_or_default().time / 10.0) as f32, blue, 1.0];
        frame.map(|_| drawn);
        Ok(())
    }
}

fn plugin() -> Plugin {
    Plugin::new().effect(Level)
}

craft_plugin::export!(plugin);
"#;

/// A level crate in a folder of its own, so `check` finds no other crate beside it.
fn level_project(parent: &Path) -> std::path::PathBuf {
    let project = parent.join("level");
    fs::create_dir(&project).unwrap();
    level_crate(&project);
    project
}

fn level_crate(dir: &Path) {
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sdk = kit.join("crates/plugin-sdk");
    let cargo = format!(
        "[package]\nname = \"level\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\ncraft-plugin = {{ path = '{}' }}\n\n[workspace]\n",
        sdk.display()
    );
    fs::write(dir.join("Cargo.toml"), cargo).unwrap();
    fs::copy(kit.join("Cargo.lock"), dir.join("Cargo.lock")).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), LEVEL_PLUGIN).unwrap();
    let manifest = r#"{"id":"test.level","name":"Level","version":"1.0.0","api":3,"entry":{"wasm":"plugin.wasm"}}"#;
    fs::write(dir.join("plugin.json"), manifest).unwrap();
}

#[test]
fn render_builds_a_crate_and_draws_the_given_inputs_as_a_check_fixture_with_the_same_ones_does() {
    use craft_plugin_host::testing::Picture;

    let temp = tempfile::tempdir().unwrap();
    let dir = level_project(temp.path());
    let in_target = |args: &[&str]| {
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("level-plugin");
        Command::new(env!("CARGO_BIN_EXE_craft-ext")).current_dir(&dir).env("CARGO_TARGET_DIR", target).args(args).output().unwrap()
    };
    let passes = |args: &[&str]| {
        let output = in_target(args);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    let blue = Picture { width: 8, height: 4, pixels: vec![[0.0, 0.0, 0.6, 1.0]; 32] };
    blue.save(&dir.join("blue.png")).unwrap();

    let said = passes(&["render", "--set", "level=0.25", "--time", "5", "--in", "blue.png", "--out", "out.png"]);
    assert!(said.starts_with("rendered `level` at 8x4 in ") && said.contains("(sandboxed): out.png"), "{said}");
    assert!(!dir.join("plugin.wasm").exists(), "render stages its build outside the plugin folder");
    let out = Picture::open(&dir.join("out.png")).unwrap();
    assert_eq!(out.rgba8(), [64, 128, 153, 255].repeat(32));

    passes(&["render", ".", "--size", "6x2", "--pattern", "checker", "--set", "level=1"]);
    let defaulted = Picture::open(&dir.join("target/level.png")).unwrap();
    assert_eq!((defaulted.width, defaulted.height, defaulted.at(5, 1)[0]), (6, 2, 1.0));
    let compare = ["render", "--set", "level=0.25", "--time", "5", "--in", "blue.png", "--out", "again.png", "--compare"];
    assert!(passes(&[&compare[..], &["out.png"]].concat()).contains("matches the stored frame out.png"));
    blue.save(&dir.join("other.png")).unwrap();
    let refused = in_target(&[&compare[..], &["other.png"]].concat());
    let error = String::from_utf8(refused.stderr).unwrap();
    assert!(!refused.status.success() && error.contains("32 of 32 pixels are off by more than 1/255"), "{error}");

    passes(&["build"]);
    let folder = dir.join("fixtures/lit");
    blue.save(&folder.join("blue.png")).unwrap();
    let config = r#"{"effect":"level","params":{"level":1},"size":[2,2],"time":10,"layers":{"other":"blue.png"},"tolerance":1}"#;
    fs::write(folder.join("params.json"), config).unwrap();
    let expected = Picture { width: 2, height: 2, pixels: vec![[1.0, 1.0, 0.6, 1.0]; 4] };
    expected.save(&folder.join("expected.png")).unwrap();
    assert!(passes(&["check"]).contains("1 fixture passed\n"));
    fs::write(folder.join("params.json"), config.replace(r#""other""#, r#""missing""#)).unwrap();
    let refused = in_target(&["check"]);
    let error = String::from_utf8(refused.stderr).unwrap();
    assert!(!refused.status.success() && error.contains("effect `level` has no layer parameter `missing`"), "{error}");
}

const SHARED_MANIFEST: &str = r#"{"id":"test.shared","name":"Shared","version":"1.0.0","api":3,"entry":{"wasm":"shared.wasm"}}"#;

#[test]
fn bench_prints_a_timing_for_every_effect_at_every_size() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), SHARED_MANIFEST);
    let printed = succeeds(dir.path(), &["bench", "--rounds", "3", "--size", "64x32", "--size", "16x8"]);
    let lines: Vec<Vec<&str>> = printed.lines().map(|line| line.split_whitespace().collect()).collect();
    assert!(printed.contains("best of 3 renders"), "{printed}");
    assert_eq!(lines[1], ["effect", "size", "sandboxed"], "{printed}");
    for (line, size) in lines[2..4].iter().zip(["64x32", "16x8"]) {
        assert_eq!((line[0], line[1], line[3]), ("peek", size, "ms"), "{printed}");
        assert!(line[2].parse::<f64>().is_ok_and(|millis| millis >= 0.0), "{printed}");
    }
}

struct Running(std::process::Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn dev_loads_the_plugin_into_the_app_and_again_when_a_file_changes() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), SHARED_MANIFEST);
    fs::create_dir_all(dir.path().join("assets/models")).unwrap();
    fs::write(dir.path().join("assets/models/gem.obj"), "v 0 0 0").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let mut command = Command::new(env!("CARGO_BIN_EXE_craft-ext"));
    command.current_dir(dir.path()).args(["dev", "--bridge", &port]).stdout(std::process::Stdio::null());
    let _dev = Running(command.spawn().unwrap());
    let (connected, accepted) = std::sync::mpsc::channel();
    std::thread::spawn(move || connected.send(listener.accept().unwrap().0));
    let stream = accepted.recv_timeout(Duration::from_secs(60)).expect("dev connects to the app");
    stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut requests = BufReader::new(stream).lines();
    let (mut loaded, mut changed) = (Vec::new(), false);
    for _ in 0..100 {
        let request: serde_json::Value = serde_json::from_str(&requests.next().unwrap().unwrap()).unwrap();
        let params = &request["params"]["params"];
        let result = if request["params"]["command"] == "plugin.load" {
            let bundle = Path::new(params["path"].as_str().unwrap());
            assert!(bundle.ends_with("target/craft-dev/test.shared"), "{}", bundle.display());
            let manifest: serde_json::Value = serde_json::from_slice(&fs::read(bundle.join("plugin.json")).unwrap()).unwrap();
            assert_eq!(fs::read_to_string(bundle.join("assets/models/gem.obj")).unwrap(), "v 0 0 0");
            loaded.push(manifest["version"].as_str().unwrap().to_string());
            serde_json::json!({})
        } else {
            assert_eq!((request["params"]["command"].as_str(), params["id"].as_str()), (Some("plugin.log"), Some("test.shared")));
            if !changed {
                fs::write(dir.path().join("plugin.json"), SHARED_MANIFEST.replace("1.0.0", "2.0.0")).unwrap();
                changed = true;
            }
            serde_json::json!({"load": 1, "missed": 0, "lines": []})
        };
        writeln!(writer, "{}", serde_json::json!({"id": request["id"], "ok": true, "result": result})).unwrap();
        if loaded.len() == 2 {
            break;
        }
    }
    assert_eq!(loaded, ["1.0.0", "2.0.0"]);
}

fn run_in(dir: &Path, program: &str, target: &str, args: &[&str]) -> Output {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join(target);
    let mut command = Command::new(program);
    command.current_dir(dir).env("CARGO_TARGET_DIR", target).env_remove("CI").env_remove("UPDATE_FRAMES");
    command.args(args).output().unwrap()
}

fn passes_in(dir: &Path, program: &str, target: &str, args: &[&str]) -> String {
    let output = run_in(dir, program, target, args);
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.status.success(), "{args:?}: {said}{}", String::from_utf8_lossy(&output.stderr));
    said
}

/// Points a plugin `craft-ext new` wrote at this checkout's kit instead of the commit it pins.
fn use_this_kit(project: &Path) {
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = project.join("Cargo.toml");
    let cargo = fs::read_to_string(&path).unwrap();
    let local: Vec<String> = cargo
        .lines()
        .map(|line| match line.split_once(" = { git = ") {
            Some((name, rest)) => {
                let folder = if name == "craft-plugin" { "plugin-sdk" } else { "plugin-host" };
                let features = if rest.contains("testing") { r#", features = ["testing"]"# } else { "" };
                format!("{name} = {{ path = '{}'{features} }}", kit.join("crates").join(folder).display())
            }
            None => line.to_string(),
        })
        .collect();
    fs::write(path, local.join("\n")).unwrap();
    fs::copy(kit.join("Cargo.lock"), project.join("Cargo.lock")).unwrap();
}

const CRAFT_EXT: &str = env!("CARGO_BIN_EXE_craft-ext");

#[test]
fn every_code_template_passes_its_own_tests_and_checks_with_only_the_placeholder_warning() {
    let dir = tempfile::tempdir().unwrap();
    for (template, name) in [("effect", "settings"), ("gpu-effect", "gpu-effect"), ("panel", "panel"), ("tool", "tool"), ("task", "task")] {
        succeeds(dir.path(), &["new", name, "--template", template, UNPUBLISHED]);
        let project = dir.path().join(name);
        use_this_kit(&project);
        if template != "effect" {
            passes_in(&project, env!("CARGO"), "templates", &["test", "--quiet"]);
        }
        passes_in(&project, CRAFT_EXT, "templates", &["build"]);
        let checked = run_in(&project, CRAFT_EXT, "templates", &["check"]);
        let warned = String::from_utf8(checked.stderr).unwrap();
        assert!(checked.status.success(), "{template}: {warned}");
        assert_eq!(warned.lines().count(), 1, "{template}: {warned}");
        assert!(warned.contains("is the placeholder"), "{template}: {warned}");
    }
    let refused = invoke(dir.path(), &["new", "other", "--template", "filter"]);
    let error = String::from_utf8(refused.stderr).unwrap();
    assert!(error.contains("pick one of effect, gpu-effect, panel, tool, task, data"), "{error}");
    assert!(!dir.path().join("other").exists());
}

#[test]
fn the_data_template_packs_its_lut_with_no_code() {
    let dir = tempfile::tempdir().unwrap();
    succeeds(dir.path(), &["new", "film-looks", "--template", "data"]);
    let project = dir.path().join("film-looks");
    succeeds(&project, &["pack"]);
    let file = fs::File::open(project.join("com.example.film-looks-0.1.0.craftplugin")).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    assert_eq!(archive.file_names_raw().collect::<Vec<_>>(), ["plugin.json", "warm.cube"].map(str::as_bytes));
    let mut text = String::new();
    archive.by_name("plugin.json").unwrap().read_to_string(&mut text).unwrap();
    let manifest = craft_plugin::Manifest::parse(&text).unwrap();
    assert!(manifest.is_data_only());
    assert_eq!((manifest.name.as_str(), manifest.contributes.luts.as_slice()), ("Film Looks", ["warm.cube".to_string()].as_slice()));
    assert!(manifest.contributes.presets.is_empty());
}

#[test]
fn the_quickstart_block_is_what_new_writes_and_it_builds_and_passes_its_fixture() {
    let quickstart = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/authors/quickstart.md")).unwrap();
    let block = quickstart.split("```rust\n").nth(1).and_then(|rest| rest.split("```").next()).expect("a rust block");
    let dir = tempfile::tempdir().unwrap();
    succeeds(dir.path(), &["new", "my-tint", UNPUBLISHED]);
    let project = dir.path().join("my-tint");
    assert_eq!(fs::read_to_string(project.join("src/lib.rs")).unwrap(), block);
    use_this_kit(&project);
    passes_in(&project, CRAFT_EXT, "templates", &["build"]);
    assert!(passes_in(&project, CRAFT_EXT, "templates", &["check"]).contains("1 fixture passed"));
}

const CLOCK_PLUGIN: &str = r#"use craft_plugin::prelude::*;

struct Clock;

impl Effect for Clock {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("clock", "Clock", "Test")PARAMS
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> Result<()> {
        let drawn = [cx.time.unwrap_or_default().time as f32, 0.0, 0.0, 1.0];
        frame.map(|_| drawn);
        Ok(())
    }
}

fn plugin() -> Plugin {
    Plugin::new().effect(Clock)
}

craft_plugin::export!(plugin);
"#;

#[test]
fn check_refuses_an_unmarked_time_dependence_and_a_parameter_declared_twice() {
    let temp = tempfile::tempdir().unwrap();
    let dir = level_project(temp.path());
    let refused = |params: &str| {
        fs::write(dir.join("src/lib.rs"), CLOCK_PLUGIN.replace("PARAMS", params)).unwrap();
        passes_in(&dir, CRAFT_EXT, "clock", &["build"]);
        let output = run_in(&dir, CRAFT_EXT, "clock", &["check"]);
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };
    let timed = refused("");
    assert!(timed.contains("effect `clock`, time:") && timed.contains("add `.time_dependent()`"), "{timed}");
    let twice = refused(r#".param(Param::checkbox("on", "On", true)).param(Param::checkbox("on", "On Again", true)).time_dependent()"#);
    assert!(twice.contains("effect `clock` declares the parameter id `on` twice"), "{twice}");
}

#[test]
fn check_warns_about_a_missing_description_and_licence_and_refuses_an_id_the_next_crate_also_has() {
    let dir = tempfile::tempdir().unwrap();
    let project = |name: &str| {
        let project = dir.path().join(name);
        fs::create_dir(&project).unwrap();
        fixture(&project, r#"{"id":"test.shared","name":"Shared","version":"1.0.0","api":3,"entry":{"wasm":"shared.wasm"}}"#);
        project
    };
    let first = project("first");
    let output = invoke(&first, &["check"]);
    let warned = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{warned}");
    let lines: Vec<&str> = warned.lines().collect();
    assert!(lines.len() == 2 && lines[0].contains("has no description") && lines[1].contains("has no licence"), "{warned}");

    fs::write(first.join("Cargo.toml"), "[package]\nname = \"first\"\nlicense = \"MIT\"\n").unwrap();
    let warned = String::from_utf8(invoke(&first, &["check"]).stderr).unwrap();
    assert_eq!(warned.lines().count(), 1, "the crate's licence counts: {warned}");
    fs::write(project("second").join("Cargo.toml"), "[package]\n").unwrap();
    let output = invoke(&first, &["check"]);
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success() && error.contains("the id `test.shared` is also used by"), "{error}");
}

#[test]
fn pack_native_puts_both_builds_in_the_package_and_the_unpacked_bundle_under_out() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("level");
    fs::create_dir(&source).unwrap();
    level_crate(&source);
    passes_in(&source, CRAFT_EXT, "level-plugin", &["pack", "--native", "--out", "../out"]);
    let bundle = dir.path().join("out/test.level");
    let manifest = craft_plugin::Manifest::parse(&fs::read_to_string(bundle.join("plugin.json")).unwrap()).unwrap();
    let library = &manifest.entry.native[&craft_plugin::native_target()];
    assert!(bundle.join(library).is_file() && bundle.join("plugin.wasm").is_file());
    assert!(!source.join("plugin.wasm").exists(), "the source folder is left as it was");
    let package = fs::File::open(dir.path().join("out/test.level-1.0.0.craftplugin")).unwrap();
    let archive = zip::ZipArchive::new(package).unwrap();
    let mut names: Vec<&[u8]> = archive.file_names_raw().collect();
    names.sort();
    let mut expected = [library.as_bytes(), b"plugin.json", b"plugin.wasm"];
    expected.sort();
    assert_eq!(names, expected);

    passes_in(&bundle, CRAFT_EXT, "level-plugin", &["pack", "--out", "../../again"]);
    assert!(dir.path().join("again/test.level").join(library).is_file());
    let refused = invoke(&bundle, &["pack", "--out", ".."]);
    assert!(!refused.status.success() && bundle.join("plugin.json").is_file());
    let holding = dir.path().join("holding");
    fs::create_dir_all(holding.join("test.level")).unwrap();
    level_crate(&holding.join("test.level"));
    let refused = invoke(&bundle, &["pack", "--out", holding.to_str().unwrap()]);
    let error = String::from_utf8(refused.stderr).unwrap();
    assert!(!refused.status.success() && error.contains("is not an unpacked bundle"), "{error}");
    assert!(holding.join("test.level/Cargo.toml").is_file());
}
