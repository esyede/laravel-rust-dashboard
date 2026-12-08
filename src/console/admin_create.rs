use laravel::console::{Console, command};
use laravel::model::create;

use crate::models::Admin;
use crate::services::auth::normalize_email;

/// Create an admin account (admins are never self-registered, D8).
#[command("admin:create")]
pub async fn admin_create(
    /// The admin's email address.
    email: String,
    /// The admin's display name.
    name: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let email = normalize_email(&email);
    let name = name.trim();
    if email.is_empty() || name.is_empty() {
        console.error("usage: admin:create {email} {name}");
        return Ok(1);
    }
    if Admin::first_where(Admin::email.eq(&email)).await?.is_some() {
        console.error(format!("admin already exists: {email}"));
        return Ok(1);
    }
    create!(Admin {
        name: name,
        email: &email,
        locale: "en"
    })
    .await?;
    console.success(format!("Admin created: {email}"));
    Ok(0)
}
