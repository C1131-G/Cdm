//! Sleep and shutdown for the "when the queue is empty" action. The engine calls this through a
//! trait so tests never touch the real machine.

use std::process::Command;

/// Things the host machine can be asked to do.
pub trait PowerActions: Send + Sync {
    /// Put the computer to sleep.
    fn sleep(&self);
    /// Shut the computer down (after a short delay the user can cancel).
    fn shutdown(&self);
}

/// Does nothing. The default, so an engine in a test or a library never powers anything off.
pub struct NoPower;
impl PowerActions for NoPower {
    fn sleep(&self) {}
    fn shutdown(&self) {}
}

/// Delay before shutdown starts, in seconds. `shutdown /a` cancels it.
pub const SHUTDOWN_DELAY_SECS: u32 = 30;

/// Uses the operating system's own commands; no `unsafe`.
pub struct SystemPower;

impl PowerActions for SystemPower {
    fn sleep(&self) {
        #[cfg(windows)]
        let _ = Command::new("rundll32.exe")
            .args(["powrprof.dll,SetSuspendState", "0,1,0"])
            .spawn();
        #[cfg(not(windows))]
        let _ = Command::new("systemctl").arg("suspend").spawn();
    }

    fn shutdown(&self) {
        #[cfg(windows)]
        let _ = Command::new("shutdown")
            .args([
                "/s",
                "/t",
                &SHUTDOWN_DELAY_SECS.to_string(),
                "/c",
                "Cdm: downloads finished",
            ])
            .spawn();
        #[cfg(not(windows))]
        let _ = Command::new("shutdown").args(["-h", "+1"]).spawn();
    }
}
