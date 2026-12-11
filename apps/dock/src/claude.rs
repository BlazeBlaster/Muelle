//! Claude Code notices. Claude Code runs `muelle --claude-hook`, which leaves
//! small files for the menu bar and, for a permission request, waits there for
//! the answer. Without an answer it prints nothing, and Claude Code asks in
//! its own window as usual.

use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, WPARAM},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        UI::WindowsAndMessaging::{
            EnumWindows, FindWindowW, GetWindowTextLengthW, GetWindowThreadProcessId,
            IsWindowVisible, PostMessageW, WM_APP,
        },
    },
    core::{BOOL, PCWSTR},
};

/// Tells the dock that the notices changed.
pub const CHANGED: u32 = WM_APP + 40;
/// The command line that makes Muelle act as Claude Code's hook.
pub const FLAG: &str = "--claude-hook";
/// Used by the uninstaller: takes the hooks out of Claude Code's settings.
pub const REMOVE_FLAG: &str = "--remove-claude-hooks";

/// How long a permission request waits in the bar before it is left to Claude
/// Code's own prompt.
const ANSWER_WAIT: Duration = Duration::from_secs(60);
/// How long a finished notice stays.
const DONE_SHOWN: Duration = Duration::from_secs(10);
const INPUT_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Permission,
    Question,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub key: String,
    pub session: String,
    pub kind: Kind,
    pub project: String,
    pub detail: String,
    /// `detail` is everything the permission would allow: only then can it be
    /// granted from the bar, if it also fits on screen.
    pub complete: bool,
    /// Tells apart the tool calls of a session.
    fingerprint: u64,
    /// The window Claude Code runs in, or zero.
    pub window: isize,
    created_ms: u64,
    expires_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
    /// Leave it to Claude Code's own prompt.
    Pass,
}

impl Answer {
    fn name(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Pass => "pass",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "allow" => Self::Allow,
            "deny" => Self::Deny,
            _ => Self::Pass,
        }
    }
}

fn directory() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Muelle\\claude"))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn ask_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("ask-{key}.json"))
}

fn reply_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("reply-{key}.txt"))
}

/// Readers never see a half-written file.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
}

fn read_notices(dir: &Path) -> Vec<Notice> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("ask-") && name.ends_with(".json")
        })
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect()
}

fn remove(dir: &Path, key: &str) {
    let _ = std::fs::remove_file(ask_path(dir, key));
}

/// The notice the bar should show: the oldest request still waiting, else the
/// newest of the rest. Expired ones are dropped.
pub fn pending() -> Option<Notice> {
    let dir = directory()?;
    pick(&dir, now_ms())
}

fn pick(dir: &Path, now: u64) -> Option<Notice> {
    let (expired, live): (Vec<_>, Vec<_>) = read_notices(dir)
        .into_iter()
        .partition(|notice| notice.expires_ms <= now);
    for notice in expired {
        remove(dir, &notice.key);
        let _ = std::fs::remove_file(reply_path(dir, &notice.key));
    }
    live.iter()
        .filter(|notice| notice.kind == Kind::Permission)
        .min_by_key(|notice| notice.created_ms)
        .or_else(|| live.iter().max_by_key(|notice| notice.created_ms))
        .cloned()
}

/// Closes a notice; a waiting permission request gets `answer`.
pub fn answer(notice: &Notice, answer: Answer) {
    let Some(dir) = directory() else {
        return;
    };
    if notice.kind == Kind::Permission
        && let Err(error) = write_atomic(&reply_path(&dir, &notice.key), answer.name())
    {
        muelle_shell::log::line(&format!("respuesta a Claude Code: {error}"));
    }
    remove(&dir, &notice.key);
}

// ---- The hook: a short-lived process started by Claude Code ----

/// `muelle --claude-hook`. It never fails the hook.
pub fn hook_main() {
    let mut input = Vec::new();
    if std::io::stdin()
        .take(INPUT_LIMIT)
        .read_to_end(&mut input)
        .is_err()
    {
        return;
    }
    let text = String::from_utf8_lossy(&input);
    let Ok(event) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        return;
    };
    if !enabled() {
        return;
    }
    if let Some(output) = handle(&event) {
        let _ = std::io::stdout().write_all(output.as_bytes());
    }
}

fn enabled() -> bool {
    matches!(
        muelle_config::load(&muelle_config::default_path()),
        Ok(Some(config)) if config.menu_bar && config.menu_bar_island_ai_notices
    )
}

fn field<'a>(event: &'a Value, name: &str) -> &'a str {
    event.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// Only these characters become part of a file name.
fn safe(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(64)
        .collect()
}

fn project(cwd: &str) -> String {
    cwd.trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn fingerprint(event: &Value) -> u64 {
    let mut hasher = DefaultHasher::new();
    field(event, "tool_name").hash(&mut hasher);
    event
        .get("tool_input")
        .map(Value::to_string)
        .hash(&mut hasher);
    hasher.finish()
}

/// Characters that could make the line read as something other than it is.
fn deceptive(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// What a permission request would allow, and whether that is all of it.
fn describe(tool: &str, input: &Value) -> (String, bool) {
    let key = match tool {
        "Bash" | "PowerShell" => "command",
        "Read" => "file_path",
        "WebFetch" => "url",
        "WebSearch" => "query",
        _ => "",
    };
    let shown = input.get(key).and_then(Value::as_str);
    // A command that leaves the sandbox is more than its text says.
    let escapes = input
        .get("dangerouslyDisableSandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (text, mut complete) = match shown {
        Some(text) => (text.to_owned(), !escapes),
        // Edits and other tools carry more than one line can show.
        None => {
            let target = input
                .get("file_path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            (format!("{tool} {target}").trim_end().to_owned(), false)
        }
    };
    complete &= !text.chars().any(deceptive) && text.chars().count() <= 400;
    let line: String = text
        .chars()
        .map(|c| if deceptive(c) { ' ' } else { c })
        .take(400)
        .collect();
    (line, complete)
}

fn handle(event: &Value) -> Option<String> {
    let session = safe(field(event, "session_id"));
    if session.is_empty() {
        return None;
    }
    let dir = directory()?;
    let name = field(event, "hook_event_name");
    let project = project(field(event, "cwd"));
    match name {
        "PermissionRequest" => ask(&dir, event, session, project),
        "Stop" => {
            clear(&dir, &session, |_| true);
            let dock = dock_window()?;
            let now = now_ms();
            let notice = Notice {
                key: format!("{session}-done"),
                session,
                kind: Kind::Done,
                project,
                detail: String::new(),
                complete: false,
                fingerprint: 0,
                window: host_window(),
                created_ms: now,
                expires_ms: now + DONE_SHOWN.as_millis() as u64,
            };
            publish(&dir, &notice, dock);
            None
        }
        // The user answered in Claude Code's own window, or moved on.
        "PostToolUse" | "UserPromptSubmit" => {
            let ran = (name == "PostToolUse").then(|| fingerprint(event));
            if clear(&dir, &session, |notice| {
                ran.is_none_or(|ran| notice.kind == Kind::Done || notice.fingerprint == ran)
            }) && let Some(dock) = dock_window()
            {
                notify(dock);
            }
            None
        }
        _ => None,
    }
}

/// Drops this session's notices that match; whether there were any.
fn clear(dir: &Path, session: &str, matches: impl Fn(&Notice) -> bool) -> bool {
    let mut any = false;
    for notice in read_notices(dir) {
        if notice.session == session && matches(&notice) {
            remove(dir, &notice.key);
            any = true;
        }
    }
    any
}

fn publish(dir: &Path, notice: &Notice, dock: HWND) {
    if let Ok(text) = serde_json::to_string(notice)
        && write_atomic(&ask_path(dir, &notice.key), &text).is_ok()
    {
        notify(dock);
    }
}

fn ask(dir: &Path, event: &Value, session: String, project: String) -> Option<String> {
    let tool = field(event, "tool_name");
    let empty = Value::Null;
    let input = event.get("tool_input").unwrap_or(&empty);
    // Questions and plans are answered in Claude Code, where they can be read.
    let question = matches!(tool, "AskUserQuestion" | "ExitPlanMode");
    let (detail, complete) = if question {
        (String::new(), false)
    } else {
        describe(tool, input)
    };
    let dock = dock_window()?;
    let now = now_ms();
    let wait = if question { DONE_SHOWN } else { ANSWER_WAIT };
    let key = format!("{session}-{}", std::process::id());
    let notice = Notice {
        key: key.clone(),
        session,
        kind: if question {
            Kind::Question
        } else {
            Kind::Permission
        },
        project,
        detail,
        complete,
        fingerprint: fingerprint(event),
        window: host_window(),
        created_ms: now,
        expires_ms: now + wait.as_millis() as u64,
    };
    publish(dir, &notice, dock);
    if question {
        return None;
    }
    let reply = reply_path(dir, &key);
    let deadline = Instant::now() + ANSWER_WAIT;
    let answer = loop {
        // The reply is written before the request is removed.
        let gone = !ask_path(dir, &key).exists();
        if let Ok(text) = std::fs::read_to_string(&reply) {
            break Answer::parse(text.trim());
        }
        if gone || Instant::now() >= deadline || dock_window().is_none() {
            break Answer::Pass;
        }
        std::thread::sleep(Duration::from_millis(120));
    };
    remove(dir, &key);
    let _ = std::fs::remove_file(reply);
    decision(answer)
}

fn decision(answer: Answer) -> Option<String> {
    let decision = match answer {
        Answer::Allow => json!({ "behavior": "allow" }),
        Answer::Deny => json!({ "behavior": "deny", "message": "Rechazado desde Muelle." }),
        Answer::Pass => return None,
    };
    Some(
        json!({
            "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": decision }
        })
        .to_string(),
    )
}

fn dock_window() -> Option<HWND> {
    // SAFETY: A static class name; the handle is only used to post messages.
    unsafe { FindWindowW(muelle_shell::dock_link::DOCK_WINDOW_CLASS, PCWSTR::null()).ok() }
}

fn notify(dock: HWND) {
    // SAFETY: Posting a message without data to another window.
    unsafe {
        let _ = PostMessageW(Some(dock), CHANGED, WPARAM(0), LPARAM(0));
    }
}

/// Every process with its parent and executable name.
fn processes() -> HashMap<u32, (u32, String)> {
    let mut processes = HashMap::new();
    // SAFETY: The snapshot handle is closed below; the entry carries its size.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return processes;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_lowercase();
            processes.insert(entry.th32ProcessID, (entry.th32ParentProcessID, name));
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    processes
}

unsafe extern "system" fn titled_windows(window: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `found` is the vector `host_window` passes for this enumeration.
    unsafe {
        let found = &mut *(found.0 as *mut Vec<(u32, isize)>);
        if IsWindowVisible(window).as_bool() && GetWindowTextLengthW(window) > 0 {
            let mut process = 0;
            GetWindowThreadProcessId(window, Some(&mut process));
            found.push((process, window.0 as isize));
        }
    }
    BOOL(1)
}

/// The window of the closest ancestor that has one: the terminal, editor or
/// app Claude Code runs in.
fn host_window() -> isize {
    let mut windows: Vec<(u32, isize)> = Vec::new();
    // SAFETY: The vector outlives the synchronous enumeration.
    unsafe {
        let _ = EnumWindows(
            Some(titled_windows),
            LPARAM(&mut windows as *mut _ as isize),
        );
    }
    let processes = processes();
    let mut process = std::process::id();
    for _ in 0..10 {
        let Some((parent, _)) = processes.get(&process) else {
            break;
        };
        process = *parent;
        // Its windows are folders, not where Claude Code runs.
        if processes
            .get(&process)
            .is_none_or(|(_, name)| name == "explorer.exe")
        {
            break;
        }
        if let Some((_, window)) = windows.iter().find(|(owner, _)| *owner == process) {
            return *window;
        }
    }
    0
}

// ---- Claude Code's settings ----

/// The hooks the notices need: event, whether Claude Code waits for it, and
/// its time limit in seconds.
const HOOKS: [(&str, bool, u64); 4] = [
    ("PermissionRequest", true, 75),
    ("Stop", false, 10),
    ("PostToolUse", false, 10),
    ("UserPromptSubmit", false, 10),
];

/// Adds or removes Muelle's hooks in `~/.claude/settings.json`, off the UI
/// thread. Nothing happens without Claude Code.
pub fn sync_settings(enabled: bool) {
    let _ = std::thread::Builder::new()
        .name("muelle-claude-settings".into())
        .spawn(move || apply_settings(enabled));
}

/// `muelle --remove-claude-hooks`: nothing stays pointing at a deleted file.
pub fn remove_settings() {
    apply_settings(false);
    muelle_shell::log::flush();
}

fn apply_settings(enabled: bool) {
    let Some(home) = std::env::var_os("USERPROFILE") else {
        return;
    };
    let folder = PathBuf::from(home).join(".claude");
    if !folder.is_dir() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = exe.to_string_lossy().into_owned();
    match edit_file(&folder.join("settings.json"), enabled.then_some(&exe)) {
        Ok(true) => muelle_shell::log::line(if enabled {
            "avisos de Claude Code: activados en su configuración"
        } else {
            "avisos de Claude Code: quitados de su configuración"
        }),
        Ok(false) => {}
        Err(error) => muelle_shell::log::line(&format!("avisos de Claude Code: {error}")),
    }
}

/// Whether the file changed. A file that is not a JSON object is left alone,
/// and the first change keeps a copy of it.
fn edit_file(path: &Path, exe: Option<&String>) -> Result<bool, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "{}".to_owned(),
        Err(error) => return Err(error.to_string()),
    };
    let mut root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|error| format!("settings.json no es JSON válido: {error}"))?;
    let Some(object) = root.as_object_mut() else {
        return Err("settings.json no es un objeto".into());
    };
    let before = object.clone();
    edit(object, exe.map(String::as_str))?;
    if *object == before {
        return Ok(false);
    }
    let backup = path.with_extension("json.bak-muelle");
    if path.exists() && !backup.exists() {
        std::fs::copy(path, backup).map_err(|error| error.to_string())?;
    }
    let mut text = serde_json::to_string_pretty(&root).map_err(|error| error.to_string())?;
    text.push('\n');
    write_atomic(path, &text).map_err(|error| error.to_string())?;
    Ok(true)
}

fn ours(hook: &Value) -> bool {
    hook.get("args")
        .and_then(Value::as_array)
        .is_some_and(|args| args.iter().any(|arg| arg.as_str() == Some(FLAG)))
}

/// Takes Muelle's hooks out and, with an executable, puts them back after
/// everyone else's.
fn edit(root: &mut Map<String, Value>, exe: Option<&str>) -> Result<(), String> {
    if let Some(hooks) = root.get_mut("hooks") {
        let events = hooks.as_object_mut().ok_or("\"hooks\" no es un objeto")?;
        let mut emptied = Vec::new();
        for (event, groups) in events.iter_mut() {
            let Some(groups) = groups.as_array_mut() else {
                continue;
            };
            let mut removed = false;
            groups.retain_mut(|group| {
                let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let count = list.len();
                list.retain(|hook| !ours(hook));
                removed |= list.len() != count;
                count == 0 || !list.is_empty()
            });
            if removed && groups.is_empty() {
                emptied.push(event.clone());
            }
        }
        for event in &emptied {
            events.shift_remove(event);
        }
        if !emptied.is_empty() && events.is_empty() {
            root.shift_remove("hooks");
        }
    }
    let Some(exe) = exe else {
        return Ok(());
    };
    let events = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("\"hooks\" no es un objeto")?;
    for (event, waited, timeout) in HOOKS {
        let mut hook = json!({
            "type": "command",
            "command": exe,
            "args": [FLAG],
            "timeout": timeout,
        });
        if !waited {
            hook["async"] = Value::Bool(true);
        }
        events
            .entry(event)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| format!("hooks.{event} no es una lista"))?
            .push(json!({ "hooks": [hook] }));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};

    fn temporary(name: &str) -> Result<PathBuf> {
        let dir = std::env::temp_dir().join(format!("muelle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn only_a_whole_plain_command_can_be_allowed() {
        let command = |text: &str| describe("Bash", &json!({ "command": text }));
        assert_eq!(command("npm test"), ("npm test".into(), true));
        assert!(!command("npm test\nrm -rf .").1);
        assert!(!command("echo \u{202E}hidden").1);
        assert!(!command(&"a".repeat(401)).1);
        assert!(
            !describe(
                "Bash",
                &json!({"command": "ls", "dangerouslyDisableSandbox": true})
            )
            .1
        );
        // An edit changes more than the line shows.
        assert_eq!(
            describe("Edit", &json!({"file_path": "a.rs", "new_string": "x"})),
            ("Edit a.rs".into(), false)
        );
    }

    #[test]
    fn the_oldest_request_goes_first_and_expired_notices_are_dropped() -> Result<()> {
        let dir = temporary("claude-pick")?;
        let notice = |key: &str, kind, created_ms, expires_ms| Notice {
            key: key.into(),
            session: key.into(),
            kind,
            project: String::new(),
            detail: String::new(),
            complete: false,
            fingerprint: 0,
            window: 0,
            created_ms,
            expires_ms,
        };
        for notice in [
            notice("done", Kind::Done, 30, 100),
            notice("late", Kind::Permission, 20, 100),
            notice("early", Kind::Permission, 10, 100),
            notice("old", Kind::Permission, 1, 50),
        ] {
            let text = serde_json::to_string(&notice)?;
            write_atomic(&ask_path(&dir, &notice.key), &text)?;
        }
        assert_eq!(pick(&dir, 60).context("sin aviso")?.key, "early");
        assert!(!ask_path(&dir, "old").exists());
        assert_eq!(pick(&dir, 100), None);
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn the_hooks_are_added_once_and_removed_without_touching_the_rest() -> Result<()> {
        let dir = temporary("claude-settings")?;
        let path = dir.join("settings.json");
        let original = "{\n  \"model\": \"opus\",\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"mine.exe\"\n          }\n        ]\n      }\n    ]\n  },\n  \"env\": {}\n}\n";
        std::fs::write(&path, original)?;
        let exe = "C:\\Muelle\\muelle.exe".to_owned();
        assert!(edit_file(&path, Some(&exe)).map_err(anyhow::Error::msg)?);
        assert!(!edit_file(&path, Some(&exe)).map_err(anyhow::Error::msg)?);
        let added: Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        assert_eq!(
            added["hooks"]["Stop"]
                .as_array()
                .context("sin lista")?
                .len(),
            2
        );
        assert_eq!(
            added["hooks"]["PermissionRequest"][0]["hooks"][0]["args"][0],
            FLAG
        );
        assert!(edit_file(&path, None).map_err(anyhow::Error::msg)?);
        assert_eq!(std::fs::read_to_string(&path)?, original);
        // Without Muelle's hooks there is nothing to rewrite.
        assert!(!edit_file(&path, None).map_err(anyhow::Error::msg)?);
        std::fs::write(&path, "not json")?;
        assert!(edit_file(&path, Some(&exe)).is_err());
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn an_answer_becomes_claude_codes_decision() -> Result<()> {
        assert_eq!(decision(Answer::Pass), None);
        let allow: Value = serde_json::from_str(&decision(Answer::Allow).context("sin decisión")?)?;
        assert_eq!(allow["hookSpecificOutput"]["decision"]["behavior"], "allow");
        let deny: Value = serde_json::from_str(&decision(Answer::Deny).context("sin decisión")?)?;
        assert_eq!(deny["hookSpecificOutput"]["decision"]["behavior"], "deny");
        Ok(())
    }
}
