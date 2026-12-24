//! `cargo build-host`: the host program in one command, from any shell.
//!
//! 1. **The VST3 SDK**, which is not in this repository: each tree of `testkit/plugins/vst3-sdk.pins` is fetched with
//!    git at its pinned commit, unless it is there already. No hooks, no submodules, and nothing in it is run.
//! 2. **The build** of `summoner-host` as it ships: optimized, no test hooks, and no path of this computer in it. The
//!    build itself checks each tree's commit and licence against the pins, and refuses any other.
//! 3. **The program is started once** and says the hash of its sources. Its path is the last line of the output.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const HELP: &str = "\
cargo build-host: build Summoner's host program

USAGE
  cargo build-host                 into target.noindex/host/
  cargo build-host --out <folder>  into a folder of yours

It fetches Steinberg's VST3 SDK (MIT) at the commits this repository names: once, into target.noindex/sdk-cache, or
into the folder that SUMMONER_VST3_SDK_CACHE names. It needs git and a C++ compiler.
";

/// What the build needs from the system, for the message when it fails.
const COMPILER: &str = if cfg!(windows) {
    "the C++ tools of Visual Studio or of its Build Tools (\"Desktop development with C++\")."
} else if cfg!(target_os = "macos") {
    "Apple's command line tools: xcode-select --install"
} else {
    "a C++ compiler, such as the package g++."
};

fn main() -> ExitCode {
    match run(env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("build-host: {why}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: impl Iterator<Item = OsString>) -> Result<(), String> {
    let Some(out) = folder(args)? else {
        print!("{HELP}");
        return Ok(());
    };
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .ok_or("this program is not in its repository")?;
    let out = out.unwrap_or_else(|| repo.join("target.noindex").join("host"));
    let cache = env::var_os("SUMMONER_VST3_SDK_CACHE")
        .filter(|named| !named.is_empty())
        .map_or_else(
            || {
                let folders = ["target.noindex", "sdk-cache", "vst3sdk"];
                folders
                    .iter()
                    .fold(repo.to_path_buf(), |at, name| at.join(name))
            },
            PathBuf::from,
        );
    let file = repo.join("testkit/plugins/vst3-sdk.pins");
    let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    for pin in pins(&text)? {
        if !is_there(&cache, &pin) {
            eprintln!("fetching {} at {} ...", pin.repository, &pin.commit[..12]);
            fetch(&cache, &pin)?;
        }
    }
    eprintln!("building summoner-host ...");
    let built = build(repo, &cache)?;
    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut program = PathBuf::new();
    for file in &built {
        let to = out.join(file.file_name().ok_or("a file without a name")?);
        fs::copy(file, &to).map_err(|e| format!("{}: {e}. Is it running?", to.display()))?;
        program = to;
    }
    let said = Command::new(&program).arg("--source-hash").output();
    match said {
        Ok(said) if said.status.success() => {
            eprint!(
                "ready. Its sources: {}",
                String::from_utf8_lossy(&said.stdout)
            );
        }
        Ok(said) => {
            return Err(format!(
                "{} does not start: {}",
                program.display(),
                said.status
            ));
        }
        Err(e) => return Err(format!("{} does not start: {e}", program.display())),
    }
    println!("{}", program.display());
    Ok(())
}

/// `None` asks for the help, `Some(None)` is no folder named.
fn folder(mut args: impl Iterator<Item = OsString>) -> Result<Option<Option<PathBuf>>, String> {
    let Some(first) = args.next() else {
        return Ok(Some(None));
    };
    let named = match first.to_str() {
        Some("-h" | "--help") => return Ok(None),
        Some("--out") => args.next().ok_or("--out needs a folder")?,
        _ => return Err(format!("{} is not known\n\n{HELP}", first.display())),
    };
    match args.next() {
        Some(more) => Err(format!("{} is not known\n\n{HELP}", more.display())),
        None => Ok(Some(Some(named.into()))),
    }
}

/// One tree of the SDK.
#[derive(Debug, PartialEq)]
struct Pin {
    name: String,
    repository: String,
    commit: String,
}

fn pins(text: &str) -> Result<Vec<Pin>, String> {
    let lines = text.lines().map(str::trim);
    lines
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut words = line.split_whitespace().map(String::from);
            match (words.next(), words.next(), words.next()) {
                (Some(name), Some(repository), Some(commit))
                    if commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()) =>
                {
                    Ok(Pin {
                        name,
                        repository,
                        commit,
                    })
                }
                _ => Err(format!("a line of the pins without a commit: {line}")),
            }
        })
        .collect()
}

/// Whether the build will find this tree: a folder `.fetch-*-<name>` whose checkout stands at the pinned commit.
fn is_there(cache: &Path, pin: &Pin) -> bool {
    let end = format!("-{}", pin.name);
    let folders = fs::read_dir(cache).into_iter().flatten().flatten();
    folders.map(|entry| entry.path()).any(|folder| {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        let head = fs::read_to_string(folder.join(".git/HEAD")).unwrap_or_default();
        name.starts_with(".fetch-") && name.ends_with(&end) && head.trim_end() == pin.commit
    })
}

/// Fetch one tree beside its place, and give it its name only when it is whole. A fetch that was stopped is begun anew.
fn fetch(cache: &Path, pin: &Pin) -> Result<(), String> {
    let part = cache.join(format!(".part-{}", pin.name));
    let problem = |e: std::io::Error| format!("{}: {e}", part.display());
    if part.exists() {
        fs::remove_dir_all(&part).map_err(problem)?;
    }
    fs::create_dir_all(&part).map_err(problem)?;
    let from = format!("https://github.com/steinbergmedia/{}.git", pin.repository);
    let commit = pin.commit.as_str();
    git(&part, &["init", "--quiet"])?;
    git(&part, &["remote", "add", "origin", &from])?;
    git(
        &part,
        &[
            "fetch",
            "--quiet",
            "--depth",
            "1",
            "--no-recurse-submodules",
            "origin",
            commit,
        ],
    )?;
    git(&part, &["checkout", "--quiet", "--detach", commit])?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let place = cache.join(format!(".fetch-{}-{}", now.as_secs(), pin.name));
    fs::rename(&part, &place).map_err(problem)?;
    if is_there(cache, pin) {
        Ok(())
    } else {
        Err(format!("{} is not at {commit}", place.display()))
    }
}

fn git(folder: &Path, args: &[&str]) -> Result<(), String> {
    let mut git = Command::new("git");
    // No hook of the user's own templates runs: this folder does not exist.
    let hooks = folder.join(".git").join("no-hooks");
    git.arg("-C").arg(folder);
    git.arg("-c")
        .arg(format!("core.hooksPath={}", hooks.display()));
    for setting in [
        "protocol.file.allow=never",
        // The files as they are in the repository: their hashes are compared.
        "core.autocrlf=false",
        "core.longpaths=true",
    ] {
        git.args(["-c", setting]);
    }
    // Set when git itself started this, for example in a hook: they would name another repository.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        git.env_remove(name);
    }
    let ended = git
        .args(args)
        .status()
        .map_err(|e| format!("git cannot be started: {e}"))?;
    if ended.success() {
        Ok(())
    } else {
        Err(format!("git {} failed in {}", args[0], folder.display()))
    }
}

/// Build the host program. The files that belong together, the program last.
fn build(repo: &Path, cache: &Path) -> Result<Vec<PathBuf>, String> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let cargo = Command::new(cargo)
        .current_dir(repo)
        .args([
            "build",
            "--release",
            "--locked",
            "--package",
            "summoner-host",
        ])
        .args(["--no-default-features", "--features", "release-loading"])
        .arg("--message-format=json-render-diagnostics")
        .env("SUMMONER_VST3_SDK_CACHE", cache)
        .env("CARGO_ENCODED_RUSTFLAGS", flags(repo))
        // The fence of this repository's own development builds.
        .env_remove("SUMMONER_DEV_PLUGIN_ROOTS")
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo cannot be started: {e}"))?;
    if !cargo.status.success() {
        return Err(format!(
            "the build failed, for the reason above. It needs {COMPILER}"
        ));
    }
    files(&String::from_utf8_lossy(&cargo.stdout))
}

/// What cargo said it built: the program, and before it the library for editor windows, which only macOS has.
fn files(messages: &str) -> Result<Vec<PathBuf>, String> {
    let (mut program, mut editor) = (None, None);
    for line in messages.lines() {
        let Ok(said) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if said["target"]["name"] == "summoner-host" {
            program = said["executable"].as_str().map(PathBuf::from).or(program);
        }
        if let Some(folder) = said["out_dir"].as_str() {
            let library = Path::new(folder).join("libsummoner_editor.dylib");
            editor = library.is_file().then_some(library).or(editor);
        }
    }
    let program = program.ok_or("cargo did not say where the program is")?;
    Ok(editor.into_iter().chain([program]).collect())
}

/// The compiler flags that keep the paths of this computer out of the program, after the caller's own flags. The last
/// one that fits counts, so the widest comes first.
fn flags(repo: &Path) -> String {
    let home = env::home_dir().unwrap_or_default();
    let named =
        |name: &str, usual: &str| env::var_os(name).map_or_else(|| home.join(usual), PathBuf::from);
    let own = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_else(|_| {
        let own = env::var("RUSTFLAGS").unwrap_or_default();
        own.split_whitespace().collect::<Vec<_>>().join("\x1f")
    });
    let mut flags = vec![own];
    for (folder, name) in [
        (home.clone(), "/home-dir"),
        (named("CARGO_HOME", ".cargo"), "/cargo"),
        (named("RUSTUP_HOME", ".rustup"), "/rustup"),
        (repo.into(), "/summoner"),
    ] {
        if !folder.as_os_str().is_empty() {
            flags.push(format!("--remap-path-prefix={}={name}", folder.display()));
        }
    }
    flags.retain(|flag| !flag.is_empty());
    flags.join("\x1f")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(line: &str) -> Result<Option<Option<PathBuf>>, String> {
        folder(line.split_whitespace().map(OsString::from))
    }

    #[test]
    fn the_folder_is_the_only_option() {
        assert_eq!(asked(""), Ok(Some(None)));
        assert_eq!(asked("--out here"), Ok(Some(Some("here".into()))));
        assert_eq!(asked("--help"), Ok(None));
        for wrong in ["--out", "here", "--out here there"] {
            assert!(asked(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn this_repositorys_pins_are_the_four_trees_that_the_build_checks() {
        let pins = pins(include_str!("../../../testkit/plugins/vst3-sdk.pins")).unwrap();
        let names: Vec<_> = pins.iter().map(|pin| pin.name.as_str()).collect();
        assert_eq!(names, ["vst3sdk", "pluginterfaces", "base", "public.sdk"]);
        assert!(super::pins("base vst3_base main").is_err());
    }

    /// A tree at another commit, one that is still being fetched, and one of another name do not count.
    #[test]
    fn a_tree_is_there_only_at_its_commit() {
        let cache = env::temp_dir().join(format!("build-host-{}", std::process::id()));
        let commit = "4f547e8e102b47de4a8b8aaf343c73b700786372";
        let pin = Pin {
            name: "base".into(),
            repository: "vst3_base".into(),
            commit: commit.into(),
        };
        let put = |name: &str, head: &str| {
            fs::create_dir_all(cache.join(name).join(".git")).unwrap();
            fs::write(cache.join(name).join(".git/HEAD"), head).unwrap();
        };
        let mut seen = vec![is_there(&cache, &pin)];
        put(".part-base", commit);
        put(".fetch-1-public.sdk", commit);
        put(".fetch-1-base", "ref: refs/heads/main\n");
        seen.push(is_there(&cache, &pin));
        put(".fetch-2-base", &format!("{commit}\n"));
        seen.push(is_there(&cache, &pin));
        fs::remove_dir_all(&cache).unwrap();
        assert_eq!(seen, [false, false, true]);
    }

    #[test]
    fn the_program_is_where_cargo_says() {
        let said = r#"{"reason":"compiler-artifact","target":{"name":"summoner"},"executable":null}
{"reason":"build-script-executed","out_dir":"/nowhere/out"}
not json
{"reason":"compiler-artifact","target":{"name":"summoner-host"},"executable":"/t/release/summoner-host"}
{"reason":"build-finished","success":true}"#;
        assert_eq!(files(said), Ok(vec!["/t/release/summoner-host".into()]));
        assert!(files("").is_err());
    }
}
