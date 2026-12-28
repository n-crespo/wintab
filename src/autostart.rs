//! Start at login. A normal process uses the Run key. An elevated one uses a
//! scheduled task, the only way to start elevated without a UAC prompt.

use std::ffi::c_void;

use windows::core::{w, Owned, Result, BSTR, HSTRING, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VARIANT;

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("win-tab");

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let token = Owned::new(token);
        let mut info = TOKEN_ELEVATION::default();
        let size = size_of::<TOKEN_ELEVATION>() as u32;
        let out = &mut info as *mut _ as *mut c_void;
        GetTokenInformation(*token, TokenElevation, Some(out), size, &mut 0).is_ok() && info.TokenIsElevated != 0
    }
}

pub fn is_enabled() -> bool {
    has_run_value() || task_folder().is_ok_and(|f| unsafe { f.GetTask(&task_name()).is_ok() })
}

pub fn set(enabled: bool) -> Result<()> {
    if has_run_value() {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, NAME).ok()? };
    }
    if !enabled {
        let folder = task_folder()?;
        return unsafe {
            match folder.GetTask(&task_name()) {
                Ok(_) => folder.DeleteTask(&task_name(), 0),
                Err(_) => Ok(()),
            }
        };
    }
    let exe = std::env::current_exe().map_err(|_| windows::core::Error::from_thread())?;
    let exe = exe.to_string_lossy();
    if is_elevated() {
        create_task(&exe)
    } else {
        let value = HSTRING::from(format!("\"{exe}\""));
        let bytes = (value.len() as u32 + 1) * 2;
        unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, NAME, REG_SZ.0, Some(value.as_ptr() as _), bytes).ok()
        }
    }
}

fn has_run_value() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}

fn task_name() -> BSTR {
    BSTR::from("win-tab")
}

fn task_folder() -> Result<ITaskFolder> {
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

fn create_task(exe: &str) -> Result<()> {
    let var = |name| std::env::var(name).unwrap_or_default();
    let user = escape(&format!("{}\\{}", var("USERDOMAIN"), var("USERNAME")));
    let exe = escape(exe);
    // The defaults would stop the task on battery power and after three days.
    let xml = format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author">
    <UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel>
  </Principal></Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command></Exec></Actions>
</Task>"#
    );
    let none = VARIANT::default();
    unsafe {
        task_folder()?.RegisterTask(
            &task_name(), &BSTR::from(xml), TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none,
        )?;
    }
    Ok(())
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
