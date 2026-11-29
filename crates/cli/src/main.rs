mod args;
mod build;
mod bundle;
mod check;
mod dev;
mod fixture;
mod kit;
mod new;
mod pack;
mod pin;
mod render;
mod store;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "Usage: craft-ext new <name> [--template effect|gpu-effect|panel|tool|task|data] | build [directory] | check [--bless] [directory] | store | pin --check [directory]... | pin <rev> [directory]
  new and pin <rev> record a kit commit only when it is on a remote branch and the kit checkout is clean:
    [--kit DIR] names the checkout (default: the one craft-ext was built from), [--allow-unpublished] skips the check
  pack [directory] [--native] [--out DIR]
  render [directory] [--effect ID] [--set ID=VALUE]... [--in IN.png | --pattern NAME] [--size WxH] [--time S] [--scale F] [--rounds N] [--compare STORED.png] [--native] [--out OUT.png]
  bench [directory] [--rounds N] [--size WxH]...
  dev [directory] [--bridge PORT]
  store enable <id> --digest <hex> [--full-access] ...: approves the build `store list` showed; see craft-ext store --help
A native build runs in craft-plugin-helper, found beside craft-ext or named by CRAFT_PLUGIN_HELPER.";

enum Command {
    Help,
    New(Vec<OsString>),
    Build(PathBuf),
    Pack(Vec<OsString>),
    Check { directory: PathBuf, bless: bool },
    Render(Vec<OsString>),
    Bench(Vec<OsString>),
    Dev(Vec<OsString>),
    Store(Vec<OsString>),
    PinCheck(Vec<PathBuf>),
    PinBump { rev: String, flags: args::Flags },
}

impl Command {
    fn parse(args: &[OsString]) -> Result<Self> {
        let Some((command, rest)) = args.split_first() else {
            return Ok(Self::Help);
        };
        let directory = |args: &[OsString]| match args {
            [] => Ok(PathBuf::from(".")),
            [dir] if !dir.is_empty() => Ok(PathBuf::from(dir)),
            _ => Err(USAGE),
        };
        match (command.to_str(), rest) {
            (Some("-h" | "--help"), []) => Ok(Self::Help),
            (Some("new"), _) => Ok(Self::New(rest.to_vec())),
            (Some("build"), _) => Ok(Self::Build(directory(rest)?)),
            (Some("pack"), _) => Ok(Self::Pack(rest.to_vec())),
            (Some("check"), _) => {
                let (args, bless) = match rest {
                    [flag, args @ ..] if flag == "--bless" => (args, true),
                    [args @ .., flag] if flag == "--bless" => (args, true),
                    _ => (rest, false),
                };
                if args.iter().any(|arg| arg.to_string_lossy().starts_with('-')) {
                    return Err(USAGE.into());
                }
                Ok(Self::Check { directory: directory(args)?, bless })
            }
            (Some("store"), _) => Ok(Self::Store(rest.to_vec())),
            (Some("render"), _) => Ok(Self::Render(rest.to_vec())),
            (Some("bench"), _) => Ok(Self::Bench(rest.to_vec())),
            (Some("dev"), _) => Ok(Self::Dev(rest.to_vec())),
            (Some("pin"), [flag, roots @ ..]) if flag == "--check" => match roots {
                [] => Ok(Self::PinCheck(vec![PathBuf::from(".")])),
                _ if roots.iter().all(|root| !root.is_empty() && !root.to_string_lossy().starts_with('-')) => {
                    Ok(Self::PinCheck(roots.iter().map(PathBuf::from).collect()))
                }
                _ => Err(USAGE.into()),
            },
            (Some("pin"), [rev, rest @ ..]) if !rev.to_string_lossy().starts_with('-') => {
                let flags = args::Flags::parse(rest, &[kit::CHECKOUT], &[kit::WAIVE])?;
                Ok(Self::PinBump { rev: rev.to_str().ok_or("revisions must be valid UTF-8")?.into(), flags })
            }
            _ => Err(USAGE.into()),
        }
    }

    fn run(self) -> Result<()> {
        match self {
            Self::Help => {
                println!("{USAGE}");
                Ok(())
            }
            Self::New(args) => new::run(&args),
            Self::Build(directory) => build::run(&directory),
            Self::Pack(args) => pack::command(&args),
            Self::Check { directory, bless } => check::run(&directory, bless),
            Self::Store(args) => store::run(&args),
            Self::Render(args) => render::run(&args),
            Self::Bench(args) => render::bench(&args),
            Self::Dev(args) => dev::run(&args),
            Self::PinCheck(roots) => pin::run_check(&roots),
            Self::PinBump { rev, flags } => pin::run_bump(&flags, &rev),
        }
    }
}

fn read_manifest(directory: &Path) -> Result<(craft_plugin::Manifest, String)> {
    let path = directory.join(craft_plugin::MANIFEST_FILE);
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let manifest = craft_plugin::Manifest::parse(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok((manifest, text))
}

fn file_in(directory: &Path, name: &str) -> Result<PathBuf> {
    let path = directory.join(name);
    let resolved = path.canonicalize().map_err(|error| format!("{}: {error}", path.display()))?;
    let root = directory.canonicalize().map_err(|error| format!("{}: {error}", directory.display()))?;
    if !resolved.starts_with(&root) || !resolved.is_file() {
        return Err(format!("{} must refer to a file inside the plugin directory", path.display()).into());
    }
    Ok(resolved)
}

fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    match Command::parse(&args).and_then(Command::run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("craft-ext: {error}");
            ExitCode::FAILURE
        }
    }
}
