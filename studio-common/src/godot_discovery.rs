//! **Where Godot is installed on this machine** (#1384): the one list of places every Godot-using
//! feature searches -- Godot Play, the scene asset reader, Gear Zero's web export, and the Plugin
//! Store's "detected" choices for a `godotPath` setting.
//!
//! Godot ships as a bare executable rather than an installer, so it is wherever the package manager
//! or the person put it, and `PATH` is rarely it: WinGet's package directory is not on `PATH` for a
//! daemon started before the install, Scoop and Steam never add Godot to it, and a macOS app bundle
//! is never on it at all. So the search names each package manager's own layout:
//!
//! | platform | searched, in this order |
//! |---|---|
//! | all | `GODOT_BIN`, then `godot` / `godot4` on `PATH` |
//! | Windows | WinGet (per-user and machine-wide `Packages`, and its `Links`), Scoop (user and global), Steam (every library in `libraryfolders.vdf`), Chocolatey, `Program Files\Godot[ Engine]` |
//! | macOS | `Godot*.app` in `/Applications` and `~/Applications`, Homebrew's `bin`, `~/.local/bin`, Steam |
//! | Linux | `~/.local/bin`, `/usr/local/bin`, `/usr/bin`, Flatpak (system and user), Snap, Steam |
//!
//! [`search_paths`] is pure: the environment and the directory listings come in through [`Host`],
//! and the paths are joined with the *target* platform's separator, so the Windows layouts are unit
//! tested on every platform rather than only on a Windows runner. Nothing here runs Godot; what a
//! caller accepts (Godot Play wants a 4.7 editor, UI Studio any 4.x) is the caller's to check.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// The platform whose layout is searched -- a parameter, not a `cfg`, so every layout is testable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    MacOs,
    Linux,
}

impl Os {
    #[must_use]
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }

    fn sep(self) -> char {
        if self == Self::Windows {
            '\\'
        } else {
            '/'
        }
    }

    fn path_list_sep(self) -> char {
        if self == Self::Windows {
            ';'
        } else {
            ':'
        }
    }
}

/// What the search reads from the machine.
pub trait Host {
    /// An environment variable, `None` when unset or empty.
    fn var(&self, name: &str) -> Option<String>;
    /// The entry names directly inside `dir`; empty when it is missing, unreadable or a file.
    fn list(&self, dir: &str) -> Vec<String>;
    /// A small text file's contents (Steam's library list).
    fn read(&self, file: &str) -> Option<String>;
}

/// The real machine.
pub struct System;

impl Host for System {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    }

    fn list(&self, dir: &str) -> Vec<String> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn read(&self, file: &str) -> Option<String> {
        let metadata = std::fs::metadata(file).ok()?;
        // libraryfolders.vdf is a few KiB; anything far larger is not the file this expects.
        if metadata.len() > 1 << 20 {
            return None;
        }
        std::fs::read_to_string(file).ok()
    }
}

fn join(os: Os, base: &str, parts: &[&str]) -> String {
    let sep = os.sep();
    let mut out = base.trim_end_matches(['/', '\\']).to_owned();
    for part in parts {
        out.push(sep);
        out.push_str(part);
    }
    out
}

/// A Godot editor executable's file name, as each platform's download names it.
fn is_godot_program(os: Os, name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if !lower.starts_with("godot") || lower.contains("console") {
        return false;
    }
    match os {
        // `Godot_v4.7-stable_win64.exe`; the `_console.exe` twin is the same editor behind a
        // console window, so listing it as well would only offer one install twice.
        Os::Windows => lower.ends_with(".exe"),
        // `godot.linuxbsd.editor.x86_64`, `Godot_v4.7-stable_linux.x86_64`: no fixed extension, so
        // the files a Godot directory also holds are what is excluded.
        Os::Linux => ![
            ".pck", ".txt", ".md", ".so", ".zip", ".desktop", ".png", ".svg",
        ]
        .iter()
        .any(|ext| lower.ends_with(ext)),
        Os::MacOs => false,
    }
}

/// Compare file names so `Godot_v4.10` sorts after `Godot_v4.9`: digit runs compare as numbers.
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        match (a.first(), b.first()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let da = a.iter().take_while(|c| c.is_ascii_digit()).count();
                let db = b.iter().take_while(|c| c.is_ascii_digit()).count();
                let (na, nb) = (&a[..da], &b[..db]);
                let na = &na[na.iter().take_while(|c| **c == b'0').count()..];
                let nb = &nb[nb.iter().take_while(|c| **c == b'0').count()..];
                let order = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
                if order != Ordering::Equal {
                    return order;
                }
                a = &a[da..];
                b = &b[db..];
            }
            (Some(x), Some(y)) => {
                let order = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                a = &a[1..];
                b = &b[1..];
            }
        }
    }
}

/// `host.list(dir)`, newest-looking version first.
fn listed(host: &dyn Host, dir: &str) -> Vec<String> {
    let mut names = host.list(dir);
    names.sort_by(|a, b| natural_cmp(b, a));
    names
}

/// The Godot programs in `dir`, and one level down in a `Godot…` folder (how a zip that holds a
/// folder unpacks: WinGet's .NET build, `Godot_v4.7-stable_mono_win64\Godot_v4.7….exe`).
fn programs_in(os: Os, host: &dyn Host, dir: &str, out: &mut Vec<String>) {
    for name in listed(host, dir) {
        if is_godot_program(os, &name) {
            out.push(join(os, dir, &[&name]));
        } else if name.to_ascii_lowercase().starts_with("godot") {
            let inner = join(os, dir, &[&name]);
            for name in listed(host, &inner) {
                if is_godot_program(os, &name) {
                    out.push(join(os, &inner, &[&name]));
                }
            }
        }
    }
}

/// The `Godot*.app` bundles in `dir`, as the executable inside each.
fn apps_in(host: &dyn Host, dir: &str, out: &mut Vec<String>) {
    for name in listed(host, dir) {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("godot") && lower.ends_with(".app") {
            out.push(join(Os::MacOs, dir, &[&name, "Contents", "MacOS", "Godot"]));
        }
    }
}

/// Every Steam library: the install itself, and each `"path"` its `libraryfolders.vdf` names.
fn steam_libraries(os: Os, host: &dyn Host, roots: &[String]) -> Vec<String> {
    let mut libraries = Vec::new();
    for root in roots {
        libraries.push(root.clone());
        let vdf = join(os, root, &["steamapps", "libraryfolders.vdf"]);
        let Some(text) = host.read(&vdf) else {
            continue;
        };
        for line in text.lines() {
            let mut fields = line.split('"').filter(|f| !f.trim().is_empty());
            if fields.next() == Some("path") {
                if let Some(path) = fields.next() {
                    libraries.push(path.replace("\\\\", "\\"));
                }
            }
        }
    }
    libraries
}

fn steam(os: Os, host: &dyn Host, roots: &[String], out: &mut Vec<String>) {
    for library in steam_libraries(os, host, roots) {
        let dir = join(os, &library, &["steamapps", "common", "Godot Engine"]);
        if os == Os::MacOs {
            apps_in(host, &dir, out);
        } else {
            programs_in(os, host, &dir, out);
        }
    }
}

/// Every place Godot may be, most specific first: what the person named (`GODOT_BIN`), then `PATH`,
/// then each package manager's layout. Not filtered for existence and not deduplicated by target --
/// see [`installed`] for that.
#[must_use]
pub fn search_paths(os: Os, host: &dyn Host) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(path) = host.var("GODOT_BIN") {
        out.push(path);
    }
    let names: &[&str] = if os == Os::Windows {
        &["godot.exe", "godot4.exe"]
    } else {
        &["godot", "godot4"]
    };
    let path_dirs: Vec<String> = host
        .var("PATH")
        .map(|value| {
            value
                .split(os.path_list_sep())
                .map(|dir| dir.trim().trim_matches('"').to_owned())
                .filter(|dir| !dir.is_empty())
                .collect()
        })
        .unwrap_or_default();
    for name in names {
        for dir in &path_dirs {
            out.push(join(os, dir, &[name]));
        }
    }
    match os {
        Os::Windows => windows(host, &mut out),
        Os::MacOs => macos(host, &mut out),
        Os::Linux => linux(host, &mut out),
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|path| {
        seen.insert(if os == Os::Windows {
            path.to_ascii_lowercase()
        } else {
            path.clone()
        })
    });
    out
}

fn windows(host: &dyn Host, out: &mut Vec<String>) {
    let os = Os::Windows;
    let local = host.var("LOCALAPPDATA").or_else(|| {
        host.var("USERPROFILE")
            .map(|home| join(os, &home, &["AppData", "Local"]))
    });
    let program_files = host
        .var("ProgramFiles")
        .unwrap_or_else(|| "C:\\Program Files".to_owned());
    let program_files_x86 = host
        .var("ProgramFiles(x86)")
        .unwrap_or_else(|| "C:\\Program Files (x86)".to_owned());
    let program_data = host
        .var("ProgramData")
        .unwrap_or_else(|| "C:\\ProgramData".to_owned());

    // WinGet: a portable package unpacks under `Packages\GodotEngine.GodotEngine_<source id>`, and
    // the alias it adds to `Links` is on PATH only for processes started after the install.
    let mut winget = Vec::new();
    if let Some(local) = &local {
        winget.push(join(os, local, &["Microsoft", "WinGet", "Packages"]));
    }
    winget.push(join(os, &program_files, &["WinGet", "Packages"]));
    for packages in &winget {
        for package in listed(host, packages) {
            if package
                .to_ascii_lowercase()
                .starts_with("godotengine.godotengine")
            {
                programs_in(os, host, &join(os, packages, &[&package]), out);
            }
        }
    }
    if let Some(local) = &local {
        for name in ["godot.exe", "godot4.exe"] {
            out.push(join(os, local, &["Microsoft", "WinGet", "Links", name]));
        }
    }

    // Scoop: `apps\godot\current` is the active version (`godot`, `godot-mono`, `godot-lts`, ...).
    let scoop_user = host.var("SCOOP").or_else(|| {
        host.var("USERPROFILE")
            .map(|home| join(os, &home, &["scoop"]))
    });
    let scoop_global = host
        .var("SCOOP_GLOBAL")
        .unwrap_or_else(|| join(os, &program_data, &["scoop"]));
    for scoop in scoop_user.iter().chain(std::iter::once(&scoop_global)) {
        let apps = join(os, scoop, &["apps"]);
        for app in listed(host, &apps) {
            if app.to_ascii_lowercase().starts_with("godot") {
                programs_in(os, host, &join(os, &apps, &[&app, "current"]), out);
            }
        }
    }

    // Steam's own install, then where people commonly put it or a library on another drive. The
    // install's `libraryfolders.vdf` names every other library.
    let mut steam_roots = vec![
        join(os, &program_files_x86, &["Steam"]),
        join(os, &program_files, &["Steam"]),
    ];
    for drive in ["C:", "D:", "E:", "F:"] {
        for dir in ["Steam", "SteamLibrary", "Program Files (x86)\\Steam"] {
            steam_roots.push(format!("{drive}\\{dir}"));
        }
    }
    steam(os, host, &steam_roots, out);

    let chocolatey = host
        .var("ChocolateyInstall")
        .unwrap_or_else(|| join(os, &program_data, &["chocolatey"]));
    out.push(join(os, &chocolatey, &["bin", "godot.exe"]));

    for dir in ["Godot", "Godot Engine"] {
        programs_in(os, host, &join(os, &program_files, &[dir]), out);
    }
}

fn macos(host: &dyn Host, out: &mut Vec<String>) {
    let os = Os::MacOs;
    let home = host.var("HOME");
    apps_in(host, "/Applications", out);
    if let Some(home) = &home {
        apps_in(host, &join(os, home, &["Applications"]), out);
    }
    // Homebrew's cask links `godot` beside its formulae: Apple silicon, then Intel.
    for bin in ["/opt/homebrew/bin", "/usr/local/bin"] {
        out.push(join(os, bin, &["godot"]));
    }
    if let Some(home) = &home {
        out.push(join(os, home, &[".local", "bin", "godot"]));
        steam(
            os,
            host,
            &[join(os, home, &["Library", "Application Support", "Steam"])],
            out,
        );
    }
}

fn linux(host: &dyn Host, out: &mut Vec<String>) {
    let os = Os::Linux;
    let home = host.var("HOME");
    let mut bins = Vec::new();
    if let Some(home) = &home {
        bins.push(join(os, home, &[".local", "bin"]));
    }
    bins.extend(["/usr/local/bin".to_owned(), "/usr/bin".to_owned()]);
    for bin in &bins {
        for name in ["godot", "godot4"] {
            out.push(join(os, bin, &[name]));
        }
    }
    out.push("/var/lib/flatpak/exports/bin/org.godotengine.Godot".to_owned());
    if let Some(home) = &home {
        out.push(join(
            os,
            home,
            &[
                ".local",
                "share",
                "flatpak",
                "exports",
                "bin",
                "org.godotengine.Godot",
            ],
        ));
    }
    out.push("/snap/bin/godot".to_owned());
    out.push("/snap/bin/godot-4".to_owned());
    if let Some(home) = &home {
        steam(
            os,
            host,
            &[
                join(os, home, &[".local", "share", "Steam"]),
                join(os, home, &[".steam", "steam"]),
                join(
                    os,
                    home,
                    &[
                        ".var",
                        "app",
                        "com.valvesoftware.Steam",
                        ".local",
                        "share",
                        "Steam",
                    ],
                ),
            ],
            out,
        );
    }
}

/// The search paths that exist, one per installed program: `identity` maps a path to what it
/// really is (the canonical file), or `None` when nothing is there. So a WinGet alias, a Homebrew
/// link and the bundle they point at are one install, listed under the first path that found it.
#[must_use]
pub fn installed(
    os: Os,
    host: &dyn Host,
    identity: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    search_paths(os, host)
        .into_iter()
        .filter(|path| identity(path).is_some_and(|real| seen.insert(real)))
        .collect()
}

/// A path's real file, following a `.app` bundle to its executable; `None` when none is there.
#[must_use]
pub fn resolve(path: &Path) -> Option<PathBuf> {
    let path = if path.extension().is_some_and(|ext| ext == "app") {
        path.join("Contents/MacOS/Godot")
    } else {
        path.to_path_buf()
    };
    if !path.is_file() {
        return None;
    }
    path.canonicalize().ok()
}

/// Godot programs installed on this machine, in search order.
#[must_use]
pub fn detect() -> Vec<String> {
    installed(Os::current(), &System, &|path| {
        resolve(Path::new(path)).map(|real| real.to_string_lossy().into_owned())
    })
}

/// [`detect`], reused for a few seconds: what a plugin service call asks on every call, so a
/// burst of calls walks the disk once rather than once each. A person's explicit read (the Plugin
/// Store, Home's check) calls [`detect`] and always sees the disk as it is.
#[must_use]
pub fn detect_cached() -> Vec<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    const FRESH: Duration = Duration::from_secs(10);
    if let Some((at, found)) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if at.elapsed() < FRESH {
            return found.clone();
        }
    }
    let found = detect();
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), found.clone()));
    found
}

/// [`search_paths`] for this machine, as paths.
#[must_use]
pub fn system_search_paths() -> Vec<PathBuf> {
    search_paths(Os::current(), &System)
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A machine made of an environment, directory listings and files, all keyed by full path.
    #[derive(Default)]
    struct Fake {
        vars: BTreeMap<String, String>,
        dirs: BTreeMap<String, Vec<String>>,
        files: BTreeMap<String, String>,
    }

    impl Fake {
        fn var(mut self, name: &str, value: &str) -> Self {
            self.vars.insert(name.into(), value.into());
            self
        }
        fn dir(mut self, dir: &str, names: &[&str]) -> Self {
            self.dirs
                .insert(dir.into(), names.iter().map(|n| (*n).to_owned()).collect());
            self
        }
        fn file(mut self, path: &str, text: &str) -> Self {
            self.files.insert(path.into(), text.into());
            self
        }
    }

    impl Host for Fake {
        fn var(&self, name: &str) -> Option<String> {
            self.vars.get(name).cloned()
        }
        fn list(&self, dir: &str) -> Vec<String> {
            self.dirs.get(dir).cloned().unwrap_or_default()
        }
        fn read(&self, file: &str) -> Option<String> {
            self.files.get(file).cloned()
        }
    }

    const WINGET: &str = r"C:\Users\ann\AppData\Local\Microsoft\WinGet\Packages";
    const WINGET_PACKAGE: &str = r"GodotEngine.GodotEngine_Microsoft.Winget.Source_8wekyb3d8bbwe";

    fn windows_user() -> Fake {
        Fake::default()
            .var("LOCALAPPDATA", r"C:\Users\ann\AppData\Local")
            .var("USERPROFILE", r"C:\Users\ann")
            .var("ProgramFiles", r"C:\Program Files")
            .var("ProgramFiles(x86)", r"C:\Program Files (x86)")
            .var("ProgramData", r"C:\ProgramData")
    }

    #[test]
    fn finds_the_winget_package_the_issue_reported_and_not_its_console_twin() {
        let host = windows_user()
            .dir(WINGET, &[WINGET_PACKAGE, "Git.Git_xyz"])
            .dir(
                &format!(r"{WINGET}\{WINGET_PACKAGE}"),
                &[
                    "Godot_v4.7-stable_win64_console.exe",
                    "Godot_v4.7-stable_win64.exe",
                ],
            );
        let paths = search_paths(Os::Windows, &host);
        let expected = format!(r"{WINGET}\{WINGET_PACKAGE}\Godot_v4.7-stable_win64.exe");
        assert!(paths.contains(&expected), "{paths:#?}");
        assert!(!paths.iter().any(|p| p.contains("console")), "{paths:#?}");
        assert!(!paths.iter().any(|p| p.contains("Git.Git")), "{paths:#?}");
    }

    #[test]
    fn finds_a_winget_mono_build_one_folder_down_and_lists_the_newest_version_first() {
        let mono = "GodotEngine.GodotEngine.Mono_Microsoft.Winget.Source_8wekyb3d8bbwe";
        let host = windows_user()
            .dir(WINGET, &[mono])
            .dir(
                &format!(r"{WINGET}\{mono}"),
                &[
                    "Godot_v4.9-stable_mono_win64",
                    "Godot_v4.10-stable_mono_win64",
                ],
            )
            .dir(
                &format!(r"{WINGET}\{mono}\Godot_v4.9-stable_mono_win64"),
                &["Godot_v4.9-stable_mono_win64.exe", "GodotSharp"],
            )
            .dir(
                &format!(r"{WINGET}\{mono}\Godot_v4.10-stable_mono_win64"),
                &["Godot_v4.10-stable_mono_win64.exe"],
            );
        let found: Vec<_> = search_paths(Os::Windows, &host)
            .into_iter()
            .filter(|p| p.contains("mono_win64.exe"))
            .collect();
        assert_eq!(
            found,
            [
                format!(
                    r"{WINGET}\{mono}\Godot_v4.10-stable_mono_win64\Godot_v4.10-stable_mono_win64.exe"
                ),
                format!(
                    r"{WINGET}\{mono}\Godot_v4.9-stable_mono_win64\Godot_v4.9-stable_mono_win64.exe"
                ),
            ]
        );
    }

    #[test]
    fn searches_windows_path_with_semicolons_and_exe_names_then_scoop_steam_and_chocolatey() {
        let host = windows_user()
            .var("PATH", r#"C:\Windows;"C:\Tools\Godot";"#)
            .dir(r"C:\Users\ann\scoop\apps", &["godot", "git"])
            .dir(r"C:\Users\ann\scoop\apps\godot\current", &["godot.exe", "godot_console.exe"])
            .file(
                r"C:\Program Files (x86)\Steam\steamapps\libraryfolders.vdf",
                "\"libraryfolders\"\n{\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n",
            )
            .dir(
                r"D:\SteamLibrary\steamapps\common\Godot Engine",
                &["godot.windows.editor.x86_64.exe", "godot.windows.editor.x86_64.console.exe"],
            );
        let paths = search_paths(Os::Windows, &host);
        for expected in [
            r"C:\Windows\godot.exe",
            r"C:\Tools\Godot\godot.exe",
            r"C:\Tools\Godot\godot4.exe",
            r"C:\Users\ann\AppData\Local\Microsoft\WinGet\Links\godot.exe",
            r"C:\Users\ann\scoop\apps\godot\current\godot.exe",
            r"D:\SteamLibrary\steamapps\common\Godot Engine\godot.windows.editor.x86_64.exe",
            r"C:\ProgramData\chocolatey\bin\godot.exe",
        ] {
            assert!(
                paths.iter().any(|p| p == expected),
                "{expected} missing from {paths:#?}"
            );
        }
        assert!(!paths.iter().any(|p| p.contains("console")), "{paths:#?}");
        assert!(!paths.iter().any(|p| p.contains(r"apps\git")), "{paths:#?}");
        // PATH comes before the package managers.
        let path_at = paths.iter().position(|p| p == r"C:\Tools\Godot\godot.exe");
        let scoop_at = paths.iter().position(|p| p.contains("scoop"));
        assert!(path_at < scoop_at);
    }

    #[test]
    fn finds_steam_installed_on_another_drive_and_its_libraries() {
        let host = windows_user()
            .file(
                r"D:\Steam\steamapps\libraryfolders.vdf",
                "\"libraryfolders\"\n{\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"G:\\\\Games\"\n\t}\n}\n",
            )
            .dir(
                r"D:\Steam\steamapps\common\Godot Engine",
                &["godot.windows.opt.tools.64.exe"],
            )
            .dir(
                r"G:\Games\steamapps\common\Godot Engine",
                &["godot.windows.editor.x86_64.exe"],
            );
        let paths = search_paths(Os::Windows, &host);
        for expected in [
            r"D:\Steam\steamapps\common\Godot Engine\godot.windows.opt.tools.64.exe",
            r"G:\Games\steamapps\common\Godot Engine\godot.windows.editor.x86_64.exe",
        ] {
            assert!(
                paths.iter().any(|p| p == expected),
                "{expected} missing from {paths:#?}"
            );
        }
    }

    #[test]
    fn godot_bin_comes_first_and_duplicates_differing_only_in_case_collapse_on_windows() {
        let host = windows_user()
            .var("GODOT_BIN", r"E:\Godot\Godot.exe")
            .var("PATH", r"C:\Tools;c:\tools");
        let paths = search_paths(Os::Windows, &host);
        assert_eq!(paths[0], r"E:\Godot\Godot.exe");
        assert_eq!(
            paths
                .iter()
                .filter(|p| p.eq_ignore_ascii_case(r"C:\Tools\godot.exe"))
                .count(),
            1
        );
    }

    #[test]
    fn finds_every_godot_app_bundle_homebrew_and_steam_on_macos() {
        let host = Fake::default()
            .var("HOME", "/Users/dev")
            .var("PATH", "/usr/bin:/opt/homebrew/bin")
            .dir(
                "/Applications",
                &["Godot.app", "Godot_mono.app", "Safari.app", "Godot 4.6.app"],
            )
            .dir("/Users/dev/Applications", &["Godot.app"])
            .dir(
                "/Users/dev/Library/Application Support/Steam/steamapps/common/Godot Engine",
                &["Godot.app"],
            );
        let paths = search_paths(Os::MacOs, &host);
        for expected in [
            "/usr/bin/godot",
            "/Applications/Godot.app/Contents/MacOS/Godot",
            "/Applications/Godot_mono.app/Contents/MacOS/Godot",
            "/Applications/Godot 4.6.app/Contents/MacOS/Godot",
            "/Users/dev/Applications/Godot.app/Contents/MacOS/Godot",
            "/opt/homebrew/bin/godot",
            "/usr/local/bin/godot",
            "/Users/dev/Library/Application Support/Steam/steamapps/common/Godot Engine/Godot.app/Contents/MacOS/Godot",
        ] {
            assert!(paths.iter().any(|p| p == expected), "{expected} missing from {paths:#?}");
        }
        assert!(!paths.iter().any(|p| p.contains("Safari")));
        assert_eq!(
            paths
                .iter()
                .filter(|p| *p == "/opt/homebrew/bin/godot")
                .count(),
            1
        );
    }

    #[test]
    fn finds_flatpak_snap_and_steam_on_linux() {
        let host = Fake::default().var("HOME", "/home/dev").dir(
            "/home/dev/.local/share/Steam/steamapps/common/Godot Engine",
            &[
                "godot.linuxbsd.editor.x86_64",
                "godot.linuxbsd.editor.x86_64.pck",
                "steam_appid.txt",
            ],
        );
        let paths = search_paths(Os::Linux, &host);
        for expected in [
            "/home/dev/.local/bin/godot",
            "/usr/bin/godot4",
            "/var/lib/flatpak/exports/bin/org.godotengine.Godot",
            "/home/dev/.local/share/flatpak/exports/bin/org.godotengine.Godot",
            "/snap/bin/godot-4",
            "/home/dev/.local/share/Steam/steamapps/common/Godot Engine/godot.linuxbsd.editor.x86_64",
        ] {
            assert!(paths.iter().any(|p| p == expected), "{expected} missing from {paths:#?}");
        }
        assert!(!paths
            .iter()
            .any(|p| p.ends_with(".pck") || p.ends_with(".txt")));
    }

    #[test]
    fn installed_keeps_existing_paths_once_per_real_program() {
        let package = format!(r"{WINGET}\{WINGET_PACKAGE}\Godot_v4.7-stable_win64.exe");
        let link = r"C:\Users\ann\AppData\Local\Microsoft\WinGet\Links\godot.exe";
        let host = windows_user()
            .var("PATH", r"C:\Users\ann\AppData\Local\Microsoft\WinGet\Links")
            .dir(WINGET, &[WINGET_PACKAGE])
            .dir(
                &format!(r"{WINGET}\{WINGET_PACKAGE}"),
                &["Godot_v4.7-stable_win64.exe"],
            );
        let real = package.clone();
        let identity = move |path: &str| -> Option<String> {
            (path == link || path == real).then(|| real.clone())
        };
        // The PATH alias is found first and stands for the package it links to.
        assert_eq!(installed(Os::Windows, &host, &identity), [link.to_owned()]);
        let none = |_: &str| None;
        assert!(installed(Os::Windows, &host, &none).is_empty());
    }

    #[test]
    fn natural_order_ranks_version_numbers_as_numbers() {
        let mut names = vec!["Godot_v4.9", "Godot_v4.10", "Godot_v4.7"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["Godot_v4.7", "Godot_v4.9", "Godot_v4.10"]);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_follows_an_app_bundle_and_rejects_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("Godot.app/Contents/MacOS");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("Godot"), "").unwrap();
        let resolved = resolve(&dir.path().join("Godot.app")).unwrap();
        assert!(resolved.ends_with("Godot.app/Contents/MacOS/Godot"));
        assert!(resolve(&dir.path().join("nothing")).is_none());
    }
}
