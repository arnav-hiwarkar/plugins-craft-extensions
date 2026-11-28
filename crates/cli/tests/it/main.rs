use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output};

const WASM: &[u8] = include_bytes!("../../../plugin-host/tests/it/fixtures/shared-before-levels.wasm");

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
    succeeds(temp.path(), &["new", "soft-glow"]);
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
    assert_eq!(manifest["api"], 2);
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
fn new_pins_the_sdk_rev() {
    let temp = tempfile::tempdir().unwrap();
    succeeds(temp.path(), &["new", "soft-glow"]);
    let output = Command::new("git").current_dir(env!("CARGO_MANIFEST_DIR")).args(["rev-parse", "HEAD"]).output().unwrap();
    let head = String::from_utf8(output.stdout).unwrap();
    let head = head.trim();
    let cargo = fs::read_to_string(temp.path().join("soft-glow/Cargo.toml")).unwrap();
    assert!(cargo.contains(&format!("craft-plugin = {{ git = \"{KIT}\", rev = \"{head}\" }}")), "{cargo}");
    assert_eq!(succeeds(temp.path(), &["pin", "--check", "soft-glow"]), format!("pinned to {KIT} at {head}\n"));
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
    fixture(dir.path(), r#"{"id":"test.shared","name":"Shared","version":"1.0.0","entry":{"wasm":"shared.wasm"}}"#);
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
fn check_reports_a_broken_manifest() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), r#"{"id":"invalid plugin","name":"Shared","version":"1.0.0","entry":{"wasm":"shared.wasm"}}"#);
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
    succeeds(dir.path(), &["new", "tint"]);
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
    fixture(dir.path(), r#"{"id":"test.shared","name":"Shared","version":"1.0.0","entry":{"wasm":"shared.wasm"}}"#);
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
    fixture(dir.path(), r#"{"id":"test.shared","name":"Shared","version":"1.0.0","entry":{"wasm":"shared.wasm"}}"#);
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
    let template = "[dependencies]\ncraft-plugin = { {{kit}} }\n";
    write(&dir.path().join("xtask/templates/Cargo.toml"), template);
    assert_eq!(succeeds(dir.path(), &["pin", "--check"]), format!("pinned to {KIT} at {REV}\n"));
    assert_eq!(succeeds(dir.path(), &["pin", REV]), "");
    assert_eq!(fs::read_to_string(dir.path().join("xtask/templates/Cargo.toml")).unwrap(), template);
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
fn bump_rewrites_every_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let libs = "https://github.com/arnav-hiwarkar/craft-libs-plugin-beta";
    kit_tree(dir.path(), libs, "branch = \"kit\"", &format!("branch=kit#{REV}"));
    let app = fs::read_to_string(dir.path().join("crates/app/Cargo.toml")).unwrap();
    let ignored = fs::read_to_string(dir.path().join("plugins/glow/target/debug/Cargo.toml")).unwrap();
    let printed = succeeds(dir.path(), &["pin", NEXT]);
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
    assert_eq!(succeeds(dir.path(), &["pin", NEXT]), "");
    check_fails(dir.path(), &["pin", "abc"], "a full 40-character lowercase hex commit");
}
