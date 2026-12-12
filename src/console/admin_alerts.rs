use laravel::console::{Console, command};

use crate::services::admin_alerts;

/// Mail the admins about failing jobs, a stuck queue and refused payments.
#[command("admin:alerts")]
pub async fn send_alerts(console: &mut Console) -> laravel::Result<u8> {
    let raised = admin_alerts::check().await?;
    if !raised.is_empty() {
        console.info(format!("alerts sent: {}", raised.join(", ")));
    }
    Ok(0)
}
