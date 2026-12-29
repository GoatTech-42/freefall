//! What `--private` (and "only this app" in the desktop app) can be asked
//! for, pure: a program's file name, the name people use for a common app,
//! the full path of one copy, or `pid:N` for one of two that run (`pid:N:start`
//! with the time that one started, as the desktop app writes it).

use crate::winlist::exe_matches;

/// What was asked for, spaces and the quotes of a copied path taken off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked<'a> {
    Name(&'a str),
    /// A name with a folder: that copy only.
    Path(&'a str),
    /// One process. With its start time, that program only: Windows gives
    /// the number to another one later.
    Pid(u32, Option<u64>),
}

pub fn asked(name: &str) -> Asked<'_> {
    let name = name.trim().trim_matches('"').trim();
    if let Some((kind, n)) = name.split_once(':')
        && kind.eq_ignore_ascii_case("pid")
    {
        let (n, start) = n.split_once(':').map_or((n, None), |(n, start)| (n, Some(start)));
        if let (Ok(pid), Ok(start)) = (n.trim().parse(), start.map(|s| s.trim().parse()).transpose()) {
            return Asked::Pid(pid, start);
        }
    }
    if name.contains(['\\', '/']) {
        Asked::Path(name)
    } else {
        Asked::Name(name)
    }
}

/// The programs behind a name people use for an app when the two differ
/// (Word is WINWORD.EXE). Only names the apps show themselves; no guesses.
pub fn programs_called(name: &str) -> &'static [&'static str] {
    let name = name.to_ascii_lowercase();
    match name.strip_prefix("microsoft ").unwrap_or(&name) {
        "word" => &["winword"],
        "excel" => &["excel"],
        "powerpoint" => &["powerpnt"],
        "onenote" => &["onenote"],
        // The new one and the classic one: both show just "Outlook".
        "outlook" => &["olk", "outlook"],
        "teams" => &["ms-teams"],
        "edge" => &["msedge"],
        "paint" => &["mspaint"],
        "calculator" => &["CalculatorApp", "win32calc"],
        "snipping tool" => &["SnippingTool"],
        "settings" => &["SystemSettings"],
        "task manager" => &["Taskmgr"],
        "file explorer" | "windows explorer" => &["explorer"],
        "vs code" | "visual studio code" => &["Code"],
        "whatsapp" => &["WhatsApp.Root", "WhatsApp"],
        "google chrome" => &["chrome"],
        "mozilla firefox" => &["firefox"],
        "vlc media player" => &["vlc"],
        // Its windows belong to soffice.bin; soffice.exe only starts it.
        "libreoffice"
        | "libreoffice writer"
        | "libreoffice calc"
        | "libreoffice impress"
        | "libreoffice draw"
        | "soffice"
        | "soffice.exe" => &["soffice.bin"],
        _ => &[],
    }
}

/// `image` is one of the programs called `name`.
pub fn is_called(image: &str, name: &str) -> bool {
    programs_called(name).iter().any(|program| exe_matches(image, program))
}

/// `image` is the copy at `path`: in any case, with either slash, with or
/// without `.exe`. A path that does not start at a drive is the end of one.
pub fn is_copy(image: &str, path: &str) -> bool {
    let plain = |s: &str| {
        let s = s.replace('/', "\\").to_lowercase();
        s.strip_suffix(".exe").map(str::to_string).unwrap_or(s)
    };
    let (image, path) = (plain(image), plain(path));
    if path.ends_with('\\') {
        return false; // a folder, not a program
    }
    if is_windows_notepad(&path) && (is_store_notepad(&image) || is_windows_notepad(&image)) {
        return true;
    }
    image == path
        || image.ends_with(&format!(
            "\\{}",
            path.trim_start_matches(".\\").trim_start_matches('\\')
        ))
}

/// `path` is one of Windows' own Notepads, which are one app in several
/// folders. On Windows 11 each of them starts the Store Notepad and ends, so
/// that one is what the user has open.
pub fn is_windows_notepad(path: &str) -> bool {
    let path = path.replace('/', "\\").to_lowercase();
    let on_drive = path.split_once(':').filter(|(drive, _)| drive.len() == 1);
    on_drive.is_some_and(|(_, rest)| {
        [
            r"\windows\notepad",
            r"\windows\system32\notepad",
            r"\windows\syswow64\notepad",
        ]
        .contains(&rest.strip_suffix(".exe").unwrap_or(rest))
    })
}

/// The Store Notepad, by the folder only Windows can put programs in.
fn is_store_notepad(image: &str) -> bool {
    image.split_once(':').is_some_and(|(_, rest)| {
        rest.starts_with(r"\program files\windowsapps\microsoft.windowsnotepad_") && rest.ends_with(r"\notepad")
    })
}

/// The file name of a program without its folder and `.exe`.
pub fn program(path: &str) -> &str {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    match file.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("exe") && !stem.is_empty() => stem,
        _ => file,
    }
}

/// What the brain, the model and the messages call the bound app: as it was
/// asked for when that is its program's name, else that name. A folder can
/// hold the user's name and a process number means nothing there, so neither
/// leaves this computer; and the rules for an app go by its program.
pub fn shared_as(name: &str, image: Option<&str>) -> String {
    match (asked(name), image) {
        (Asked::Name(n), Some(image)) if !exe_matches(image, n) && is_called(image, n) => program(image).into(),
        (Asked::Name(n), _) => n.into(),
        (_, Some(image)) => program(image).into(),
        (Asked::Path(p), None) => program(p).into(),
        (Asked::Pid(..), None) => "the app you chose".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORD: &str = r"C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE";

    #[test]
    fn a_name_a_path_and_a_process_are_told_apart() {
        assert_eq!(asked("  notepad "), Asked::Name("notepad"));
        assert_eq!(asked(r#" "C:\My Apps\a.exe" "#), Asked::Path(r"C:\My Apps\a.exe"));
        assert_eq!(asked("PID: 42"), Asked::Pid(42, None));
        assert_eq!(
            asked("pid:42:134112345678901234"),
            Asked::Pid(42, Some(134_112_345_678_901_234))
        );
        for name in ["pid:", "pid:x", "pid:-1", "pid 42", "pid:42:", "pid:42:x", "pid:42:1:2"] {
            assert_eq!(asked(name), Asked::Name(name));
        }
    }

    #[test]
    fn a_path_is_that_copy_only() {
        let image = r"C:\Tools\New\Editor.exe";
        for path in [
            r"C:\Tools\New\Editor.exe",
            "c:/tools/new/EDITOR.EXE",
            r"C:\Tools\New\editor",
            r"New\Editor.exe",
            r".\editor.exe",
        ] {
            assert!(is_copy(image, path), "{path}");
        }
        for path in [
            r"C:\Tools\Old\Editor.exe",
            r"D:\Tools\New\Editor.exe",
            r"ew\Editor.exe",
            r"C:\Tools\New\",
            r"\",
            r"C:\Tools\New\Editor.exe.bak",
        ] {
            assert!(!is_copy(image, path), "{path}");
        }
    }

    #[test]
    fn the_notepad_of_windows_is_the_store_one_on_windows_11() {
        let store = r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2410.21.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe";
        for path in [
            r"C:\Windows\System32\notepad.exe",
            "c:/windows/notepad",
            r"C:\Windows\SysWOW64\Notepad.exe",
        ] {
            assert!(is_copy(store, path), "{path}");
            assert!(is_copy(r"C:\Windows\System32\notepad.exe", path), "{path}");
        }
        for path in [
            r"D:\tools\notepad.exe",
            r"C:\tools\windows\notepad.exe",
            r"C:\Windows\write.exe",
        ] {
            assert!(!is_copy(store, path), "{path}");
        }
        // Only that one: another program of this name is not it.
        for image in [
            r"D:\tools\Notepad.exe",
            r"C:\Tools\Microsoft.WindowsNotepad_1\Notepad.exe",
        ] {
            assert!(!is_copy(image, r"C:\Windows\System32\notepad.exe"), "{image}");
        }
    }

    #[test]
    fn neither_a_folder_nor_a_process_number_leaves_this_computer() {
        let mine = r"C:\Users\Ada Lovelace\tools\notepad.exe";
        assert_eq!(shared_as(mine, Some(mine)), "notepad");
        assert_eq!(shared_as(mine, None), "notepad");
        assert_eq!(shared_as("pid:42", Some(mine)), "notepad");
        assert_eq!(shared_as("pid:42", None), "the app you chose");
        assert_eq!(shared_as("pid:42:7", Some(mine)), "notepad");
        // As typed, when that is the program.
        assert_eq!(shared_as(" Notepad ", Some(mine)), "Notepad");
        assert_eq!(shared_as("Word", Some(WORD)), "WINWORD");
        assert_eq!(shared_as("Word", Some(r"C:\Games\word.exe")), "Word");
        assert_eq!(shared_as("excel", None), "excel");
    }

    #[test]
    fn everyday_names_are_the_ones_apps_show() {
        assert!(is_called(WORD, "Microsoft Word") && is_called(WORD, "word"));
        assert!(!is_called(WORD, "wor") && !is_called(r"C:\x\wordpad.exe", "word"));
        assert!(is_called(r"C:\LibreOffice\program\soffice.bin", "LibreOffice Calc"));
        assert_eq!(programs_called("Notepad"), [""; 0]);
    }
}
