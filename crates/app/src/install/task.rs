//! The scheduled task that starts deskgrid at logon, with administrator rights and no UAC prompt.

use std::path::Path;

use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, VARIANT_BOOL},
        System::{
            Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
            TaskScheduler::{
                IRegisteredTask, ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE,
                TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
            },
            Variant::VARIANT,
        },
    },
    core::{BSTR, Result},
};

const NAME: &str = "deskgrid";

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `user` is a SID. Without `at_logon` the task is only there to be started by hand.
fn definition(exe: &Path, user: &str, at_logon: bool) -> String {
    let exe = escape(&exe.display().to_string());
    let folder = exe.rsplit_once('\\').map_or("", |(folder, _)| folder);
    // Priority 4 is that of ordinary programs. The default, 7, also lowers disk access.
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.4" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Author>deskgrid</Author>
    <Description>Starts deskgrid when you sign in. Its settings can switch that off.</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>{at_logon}</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>"{exe}"</Command>
      <WorkingDirectory>{folder}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>"#
    )
}

/// COM has to be set up on this thread.
fn root() -> Result<ITaskFolder> {
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

fn task() -> Result<IRegisteredTask> {
    unsafe { root()?.GetTask(&BSTR::from(NAME)) }
}

/// Replaces the task if there is one.
pub fn register(exe: &Path, user: &str, at_logon: bool) -> Result<()> {
    // Administrators and the system may do anything. The user may look at it and start it, also
    // without administrator rights, so that deskgrid can be started from the start menu.
    let access = format!("D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;{user})");
    unsafe {
        root()?.RegisterTask(
            &BSTR::from(NAME),
            &BSTR::from(definition(exe, user, at_logon)),
            TASK_CREATE_OR_UPDATE.0,
            &VARIANT::default(),
            &VARIANT::default(),
            TASK_LOGON_INTERACTIVE_TOKEN,
            &VARIANT::from(access.as_str()),
        )?;
    }
    Ok(())
}

pub fn run() -> Result<()> {
    unsafe { task()?.Run(&VARIANT::default()).map(drop) }
}

pub fn delete() -> Result<()> {
    match unsafe { root()?.DeleteTask(&BSTR::from(NAME), 0) } {
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
        result => result,
    }
}

/// Whether the installed deskgrid starts at logon. The task itself is always enabled, or it couldn't
/// be started by hand either.
pub fn starts_at_logon() -> Result<bool> {
    let mut enabled = VARIANT_BOOL::default();
    unsafe {
        let trigger = task()?.Definition()?.Triggers()?.get_Item(1)?;
        trigger.Enabled(&mut enabled)?;
    }
    Ok(enabled.as_bool())
}

/// Makes the installed deskgrid start at logon or not. Does nothing if that's so already. Takes a
/// moment, and sets up COM on the calling thread.
pub fn set_start_at_logon(on: bool) -> Result<()> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    match starts_at_logon() {
        Ok(now) if now == on => return Ok(()),
        Ok(_) => {}
        Err(e) => log::warn!("the logon task: {e}"),
    }
    let exe = super::exe(&super::folder()?);
    register(&exe, &crate::system::user_sid()?, on)?;
    log::info!("starting at logon: {on}");
    Ok(())
}
