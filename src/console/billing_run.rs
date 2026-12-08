use laravel::console::{Console, command};

use crate::services::billing;

/// Issue renewal invoices, send reminders and end lapsed plans.
#[command("billing:run")]
pub async fn billing_run(console: &mut Console) -> laravel::Result<u8> {
    let result = billing::run().await?;
    if result != billing::RunResult::default() {
        console.info(format!(
            "renewals {}, reminders {}, expired invoices {}, ended plans {}",
            result.renewals, result.reminders, result.expired, result.ended
        ));
    }
    Ok(0)
}
