use laravel::console::{Console, command};

use crate::services::{reminders, tasks};

/// Send the reminders whose time has come.
#[command("reminders:send")]
pub async fn reminders_send(console: &mut Console) -> laravel::Result<u8> {
    let sent = reminders::send_due().await?;
    if sent > 0 {
        console.info(format!("sent {sent} reminder(s)"));
    }
    Ok(0)
}

/// Tell assignees about the tasks that fell due.
#[command("tasks:notify-due")]
pub async fn tasks_notify_due(console: &mut Console) -> laravel::Result<u8> {
    let told = tasks::notify_due().await?;
    if told > 0 {
        console.info(format!("told {told} assignee(s) about due tasks"));
    }
    Ok(0)
}
