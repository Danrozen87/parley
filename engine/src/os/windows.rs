//! Windows. Written from the documentation of the Win32 and WinRT APIs and checked by the
//! compiler (`cargo check --target x86_64-pc-windows-msvc`) on a Mac; it runs in CI on
//! `windows-latest`, and has not been run on a Windows PC by a person. docs/windows.md is
//! the checklist for that.
//!
//!   private files   the profile's own access control, not a new one (`private_dir`)
//!   processes       OpenProcess and its creation time, job objects, a handle to the parent
//!   console         SetConsoleCtrlHandler, SetConsoleMode
//!   secrets         Credential Manager (CredWriteW, CredReadW, CredDeleteW)
//!   local voice     Windows.Media.SpeechSynthesis, played through parley's own speaker
//!   microphone      the privacy switch for desktop apps, read from the registry

use super::{Keystore, LocalVoice};
use std::ffi::c_void;
use std::fs;
use std::io::{self, BufRead};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetHandleInformation, ERROR_BROKEN_PIPE, ERROR_NO_DATA, FILETIME, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    STILL_ACTIVE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Credentials::{CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC};
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, SetConsoleCtrlHandler, SetConsoleMode, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT,
    CTRL_SHUTDOWN_EVENT, ENABLE_ECHO_INPUT, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

pub const NAME: &str = "Windows";

pub const MIC_PERMISSION: &str =
    "Turn on \"Let desktop apps access your microphone\" under Settings > Privacy & security > Microphone, and check that the input is not muted.";

pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

fn known(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(fallback))
}

/// `%APPDATA%\parley`: settings roam with the user.
pub fn config_dir() -> PathBuf {
    known("APPDATA", "AppData\\Roaming").join("parley")
}

/// `%LOCALAPPDATA%\parley\state`: locks, flags, the record and scratch audio stay on this machine.
pub fn state_dir() -> PathBuf {
    known("LOCALAPPDATA", "AppData\\Local").join("parley").join("state")
}

// ───────────────────────── private files ─────────────────────────
//
// Parley's files live under the user's profile (`%APPDATA%`, `%LOCALAPPDATA%`), whose access
// control list grants the user, SYSTEM and the Administrators group and nobody else, and is
// inherited by everything made inside it. Parley relies on that and sets no list of its own:
// building one by hand is easy to get subtly wrong, and a wrong one is worse than the
// profile's. A state directory moved outside the profile (`PARLEY_STATE`) is as private as
// the place it was moved to.

pub fn private_dir(_path: &Path) -> io::Result<()> {
    Ok(())
}

pub fn private_open(_o: &mut fs::OpenOptions) {}

pub fn private_fix(_f: &fs::File) {}

pub fn make_private(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// The volume and file index need an open handle (and an API Rust has not made stable for
/// `Metadata`): on Windows the creation time in `super::folder_id` tells folders apart.
pub fn file_id(_meta: &fs::Metadata) -> String {
    "-".to_string()
}

// ───────────────────────── processes ─────────────────────────

/// A process handle that is closed when it goes.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn open(pid: u32, access: u32) -> Option<Owned> {
    let h = unsafe { OpenProcess(access, 0, pid) };
    (!h.is_null()).then_some(Owned(h))
}

/// When a process was created, as a time.
fn created(h: HANDLE) -> Option<SystemTime> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut made, mut ended, mut kernel, mut user) = (zero, zero, zero, zero);
    if unsafe { GetProcessTimes(h, &mut made, &mut ended, &mut kernel, &mut user) } == 0 {
        return None;
    }
    // 100 ns ticks since 1601-01-01.
    let ticks = (u64::from(made.dwHighDateTime) << 32) | u64::from(made.dwLowDateTime);
    let unix = ticks.checked_sub(116_444_736_000_000_000)?;
    Some(UNIX_EPOCH + Duration::from_nanos(unix * 100))
}

fn running(h: HANDLE) -> bool {
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32 }
}

pub fn alive(pid: u32) -> bool {
    pid != 0 && open(pid, PROCESS_QUERY_LIMITED_INFORMATION).is_some_and(|h| running(h.0))
}

/// Alive, and the process that wrote its id at `written`, not a later one given the same id:
/// Windows reuses ids soon, so a process created after the id was written is another.
pub fn alive_since(pid: u32, written: SystemTime) -> bool {
    let Some(h) = (pid != 0).then(|| open(pid, PROCESS_QUERY_LIMITED_INFORMATION)).flatten() else { return false };
    running(h.0) && created(h.0).is_some_and(|at| at <= written + Duration::from_secs(2))
}

/// Job objects of processes parley started, by the id of the process it started, so that
/// `kill` ends the whole group: a `claude.cmd` shim and the node process it starts.
static JOBS: Mutex<Vec<(u32, usize)>> = Mutex::new(Vec::new());

pub fn kill(pid: u32) {
    let job = JOBS.lock().ok().and_then(|jobs| jobs.iter().find(|(p, _)| *p == pid).map(|(_, j)| *j));
    if let Some(job) = job {
        unsafe { TerminateJobObject(job as HANDLE, 1) };
        return;
    }
    if let Some(h) = open(pid, PROCESS_TERMINATE) {
        unsafe { TerminateProcess(h.0, 1) };
    }
}

/// The job object of `group` is the group here.
pub fn own_group(_cmd: &mut Command) {}

pub fn end_group(child: &mut Child) {
    kill(child.id());
    let _ = child.kill();
}

/// A job object holding one child and everything it starts, set to end them all when its
/// last handle closes: when this is dropped, or when parley itself dies.
pub struct Group {
    job: usize,
    pid: u32,
}

pub fn group(child: &Child) -> Group {
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Group { job: 0, pid: 0 };
    }
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    let set = unsafe {
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(), size)
    };
    // Assigned right after the start: a process the child starts in that instant is outside
    // the group. A shim needs longer than that to start node.
    if set == 0 || unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) } == 0 {
        unsafe { CloseHandle(job) };
        return Group { job: 0, pid: 0 };
    }
    if let Ok(mut jobs) = JOBS.lock() {
        jobs.push((child.id(), job as usize));
    }
    Group { job: job as usize, pid: child.id() }
}

impl Drop for Group {
    fn drop(&mut self) {
        if self.job != 0 {
            if let Ok(mut jobs) = JOBS.lock() {
                jobs.retain(|(p, _)| *p != self.pid);
            }
            unsafe { CloseHandle(self.job as HANDLE) };
        }
    }
}

/// This process's parent, from a snapshot of the process list.
fn parent_id() -> u32 {
    let me = std::process::id();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE {
        return 0;
    }
    let snap = Owned(snap);
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut more = unsafe { Process32FirstW(snap.0, &mut entry) } != 0;
    while more {
        if entry.th32ProcessID == me {
            return entry.th32ParentProcessID;
        }
        more = unsafe { Process32NextW(snap.0, &mut entry) } != 0;
    }
    0
}

/// A handle to the parent, opened once and kept: as long as it is open, the parent's id
/// cannot go to another process, and waiting on it says when the parent is gone.
static PARENT: OnceLock<usize> = OnceLock::new();

pub fn parent() -> u32 {
    let pid = parent_id();
    PARENT.get_or_init(|| {
        let Some(h) = open(pid, PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION) else { return 0 };
        // A parent created after this process is not its parent: the id was reused.
        let mine = created(unsafe { GetCurrentProcess() });
        if created(h.0).zip(mine).is_some_and(|(theirs, mine)| theirs > mine) {
            return 0;
        }
        let raw = h.0 as usize;
        std::mem::forget(h); // kept for the life of the process
        raw
    });
    pid
}

pub fn orphaned(_parent: u32) -> bool {
    // The parent is gone.
    if let Some(&h) = PARENT.get().filter(|h| **h != 0) {
        if unsafe { WaitForSingleObject(h as HANDLE, 0) } == WAIT_OBJECT_0 {
            return true;
        }
    }
    // Nobody holds the other end of stderr: a write of nothing fails on a pipe whose reader
    // has closed it, and succeeds on a console or a file.
    let err = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if err.is_null() || err == INVALID_HANDLE_VALUE {
        return false;
    }
    let mut written = 0u32;
    let ok = unsafe { WriteFile(err, std::ptr::null(), 0, &mut written, std::ptr::null_mut()) } != 0;
    !ok && matches!(unsafe { GetLastError() }, ERROR_BROKEN_PIPE | ERROR_NO_DATA)
}

const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A process with no console and a group of its own, which a Ctrl+C in the hook's console
/// does not reach. The hook's own std handles are made non-inheritable first: the companion
/// must not hold the hook's stderr pipe open, or Claude Code would wait for it to close.
pub fn detach(cmd: &mut Command) {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let h = unsafe { GetStdHandle(which) };
        if !h.is_null() && h != INVALID_HANDLE_VALUE {
            unsafe { SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) };
        }
    }
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

unsafe extern "system" fn on_ctrl(kind: u32) -> windows_sys::core::BOOL {
    super::STOP.store(true, Relaxed);
    // For a closed console, a logoff or a shutdown, Windows ends the process when this
    // returns: give the listener a moment to wind down first.
    if matches!(kind, CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT) {
        std::thread::sleep(Duration::from_millis(400));
    }
    i32::from(matches!(kind, CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT))
}

pub fn catch_stop() {
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl), 1) };
}

pub fn read_hidden() -> String {
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode = 0u32;
    let console = !input.is_null() && unsafe { GetConsoleMode(input, &mut mode) } != 0;
    if console {
        unsafe { SetConsoleMode(input, mode & !ENABLE_ECHO_INPUT) };
    }
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    if console {
        unsafe { SetConsoleMode(input, mode) };
        out!();
    }
    line.trim().to_string()
}

pub fn shell(line: &str) -> Command {
    let mut cmd = Command::new("cmd");
    cmd.arg("/C").raw_arg(line);
    cmd
}

/// A program at this path, as given or with one of the PATHEXT extensions.
pub fn executable(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    exts.split(';').filter(|e| !e.is_empty()).map(|e| path.with_extension(e.trim_start_matches('.'))).find(|p| p.is_file())
}

/// Besides PATH: where Claude Code's own installer puts `claude`, and where npm puts its shims.
pub fn extra_path() -> impl Iterator<Item = PathBuf> {
    [home().join(".local\\bin"), known("APPDATA", "AppData\\Roaming").join("npm"), known("LOCALAPPDATA", "AppData\\Local").join("parley\\bin")].into_iter()
}

// ───────────────────────── secrets ─────────────────────────

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The Windows Credential Manager: one generic credential per key, `parley:<account>`, kept
/// for this user on this machine. The key never goes on a command line.
struct Credentials;

impl Credentials {
    /// `parley:<account>`, or under the name `PARLEY_KEYSTORE` gives (a test's own).
    fn target(account: &str) -> Vec<u16> {
        let name = std::env::var("PARLEY_KEYSTORE").ok().filter(|n| !n.is_empty() && n != "off").unwrap_or_else(|| "parley".to_string());
        wide(&format!("{name}:{account}"))
    }
}

impl Keystore for Credentials {
    fn name(&self) -> &'static str {
        "the Windows Credential Manager"
    }

    fn store(&self, account: &str, key: &str) -> bool {
        let (mut target, mut user) = (Self::target(account), wide("parley"));
        let mut blob = key.as_bytes().to_vec();
        let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
        cred.Type = CRED_TYPE_GENERIC;
        cred.TargetName = target.as_mut_ptr();
        cred.UserName = user.as_mut_ptr();
        cred.CredentialBlobSize = blob.len() as u32;
        cred.CredentialBlob = blob.as_mut_ptr();
        cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
        let written = unsafe { CredWriteW(&cred, 0) } != 0;
        written && self.get(account).is_some_and(|v| v == key)
    }

    fn read_cmd(&self, account: &str) -> String {
        super::key_cmd(account)
    }

    fn get(&self, account: &str) -> Option<String> {
        let target = Self::target(account);
        let mut found: *mut CREDENTIALW = std::ptr::null_mut();
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) } == 0 || found.is_null() {
            return None;
        }
        let key = unsafe {
            let c = &*found;
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            String::from_utf8_lossy(bytes).trim().to_string()
        };
        unsafe { CredFree(found.cast::<c_void>()) };
        Some(key).filter(|k| !k.is_empty())
    }

    fn delete(&self, account: &str) -> bool {
        unsafe { CredDeleteW(Self::target(account).as_ptr(), CRED_TYPE_GENERIC, 0) != 0 }
    }
}

pub fn keystore() -> Option<Box<dyn Keystore>> {
    Some(Box::new(Credentials))
}

// ───────────────────────── the microphone's privacy switch ─────────────────────────

fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let (key, value) = (wide(key), wide(value));
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let read = unsafe { RegGetValueW(root, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast::<c_void>(), &mut size) };
    (read == 0).then(|| String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

/// Windows has one switch for every desktop app's microphone, and one for the whole machine
/// above it. With either set to "Deny", the microphone delivers silence and no error.
pub fn mic_denied() -> Option<String> {
    const STORE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";
    let denied = |root, key: &str| reg_string(root, key, "Value").is_some_and(|v| v.eq_ignore_ascii_case("Deny"));
    if denied(HKEY_LOCAL_MACHINE, STORE) {
        return Some("microphone access is switched off for this whole device (Settings > Privacy & security > Microphone)".into());
    }
    if denied(HKEY_CURRENT_USER, STORE) {
        return Some("microphone access is switched off for this account (Settings > Privacy & security > Microphone)".into());
    }
    if denied(HKEY_CURRENT_USER, &format!("{STORE}\\NonPackaged")) {
        return Some("\"Let desktop apps access your microphone\" is off (Settings > Privacy & security > Microphone)".into());
    }
    None
}

// ───────────────────────── what doctor says of the system ─────────────────────────

/// "Windows 11 (build 22631, 23H2)". The registry's ProductName says "Windows 10" on
/// Windows 11 as well; the build number tells them apart (22000 and later is 11).
pub fn release() -> String {
    const KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let build = reg_string(HKEY_LOCAL_MACHINE, KEY, "CurrentBuild").unwrap_or_default();
    let shown = reg_string(HKEY_LOCAL_MACHINE, KEY, "DisplayVersion").map(|v| format!(", {v}")).unwrap_or_default();
    let name = if build.parse::<u32>().is_ok_and(|b| b >= 22000) { "Windows 11" } else { "Windows 10" };
    if build.is_empty() {
        "Windows".to_string()
    } else {
        format!("{name} (build {build}{shown})")
    }
}

/// The command registered for `parley://` links (install.ps1), as the registry holds it.
pub fn link_handler() -> Option<String> {
    reg_string(HKEY_CURRENT_USER, "Software\\Classes\\parley\\shell\\open\\command", "").filter(|c| !c.trim().is_empty())
}

// ───────────────────────── the clock ─────────────────────────

/// The local time's distance from UTC in minutes, daylight saving included.
pub fn utc_offset() -> Option<i64> {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut tz: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    // UTC = local time + bias; 1 is standard time, 2 daylight time, 0 a zone without either.
    let bias = match unsafe { GetTimeZoneInformation(&mut tz) } {
        1 => tz.Bias + tz.StandardBias,
        2 => tz.Bias + tz.DaylightBias,
        0 => tz.Bias,
        _ => return None,
    };
    Some(-i64::from(bias))
}

// ───────────────────────── the local voice ─────────────────────────

/// Windows' own speech synthesizer (Windows.Media.SpeechSynthesis): it writes the sound to
/// memory, and parley plays it on its own speaker, so it is stopped and measured as every
/// other voice is. The voices are those under Settings > Time & language > Speech.
struct WinVoice;

mod winrt {
    use windows::core::HSTRING;
    use windows::Media::SpeechSynthesis::SpeechSynthesizer;
    use windows::Storage::Streams::DataReader;
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    fn init() {
        // Once per thread; "already initialised" is as good as done.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    }

    /// (display name, language tag) of every voice installed.
    pub fn voices() -> windows::core::Result<Vec<(String, String)>> {
        init();
        let all = SpeechSynthesizer::AllVoices()?;
        let mut out = Vec::new();
        for v in all {
            out.push((v.DisplayName()?.to_string(), v.Language()?.to_string()));
        }
        Ok(out)
    }

    /// The text as a WAV file in memory.
    pub fn speak(text: &str, voice: Option<&str>, speed: f64) -> windows::core::Result<Vec<u8>> {
        init();
        let synth = SpeechSynthesizer::new()?;
        if let Some(name) = voice {
            for v in SpeechSynthesizer::AllVoices()? {
                if v.DisplayName()? == name {
                    synth.SetVoice(&v)?;
                    break;
                }
            }
        }
        if (speed - 1.0).abs() > 0.01 {
            synth.Options()?.SetSpeakingRate(speed)?;
        }
        let stream = synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.join()?;
        let size = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut wav = vec![0u8; size as usize];
        reader.ReadBytes(&mut wav)?;
        Ok(wav)
    }
}

impl LocalVoice for WinVoice {
    fn name(&self) -> String {
        "the Windows voice".to_string()
    }

    /// Never run as a program: `synthesize` is the way.
    fn command(&self, _voice: Option<&str>, _speed: f64) -> Command {
        Command::new("cmd")
    }

    fn voices(&self) -> Vec<(String, String)> {
        winrt::voices().unwrap_or_default()
    }

    fn pick(&self, voices: &[(String, String)], lang: &str) -> Option<String> {
        voices.iter().find(|(_, tag)| tag.to_lowercase().split('-').next() == Some(lang)).map(|(name, _)| name.clone())
    }

    fn hint(&self) -> Option<&'static str> {
        Some("add voices under Settings > Time & language > Speech")
    }

    fn synthesize(&self, text: &str, voice: Option<&str>, speed: f64) -> Option<Result<Vec<u8>, String>> {
        Some(winrt::speak(text, voice, speed).map_err(|e| format!("the Windows voice: {e}")))
    }
}

/// The default `say` stands for Windows' own voice.
pub fn default_voice(cmd: &str) -> Result<Box<dyn LocalVoice>, String> {
    if cmd == "say" {
        return Ok(Box::new(WinVoice));
    }
    Err(super::voice::missing(cmd))
}
