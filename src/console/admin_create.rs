use laravel::console::{Console, command};
use laravel::model::{create, update};

use crate::models::Admin;
use crate::services::auth::normalize_email;

/// Create an admin account (admins are never self-registered).
#[command("admin:create")]
pub async fn admin_create(
    /// The admin's email address.
    email: String,
    /// The admin's display name.
    name: String,
    /// Platform access role.
    #[arg(long)]
    role: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let role = role.unwrap_or_else(|| "platform".into());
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
    if !Admin::ACCESS_ROLES.contains(&role.as_str()) {
        console.error("role must be platform, kyc, billing, or backup");
        return Ok(1);
    }
    let admin = create!(Admin {
        name: name,
        email: &email,
        locale: "en",
        access_role: &role
    })
    .await?;
    crate::services::activity::operator_access_changed("admin.operator_created", admin.id, &role);
    console.success(format!("Admin created: {email}"));
    Ok(0)
}

/// Set the access role of an existing platform operator.
#[command("admin:role")]
pub async fn admin_role(email: String, role: String, console: &mut Console) -> laravel::Result<u8> {
    if !Admin::ACCESS_ROLES.contains(&role.as_str()) {
        console.error("role must be platform, kyc, billing, or backup");
        return Ok(1);
    }
    let Some(mut admin) = Admin::first_where(Admin::email.eq(normalize_email(&email))).await? else {
        console.error("admin not found");
        return Ok(1);
    };
    if admin.access_role != role {
        laravel::db::transaction(async |_| {
            update!(admin { access_role: &role }).await?;
            crate::models::AdminMcpToken::query()
                .filter(crate::models::AdminMcpToken::admin_id.eq(admin.id))
                .delete()
                .await?;
            Ok(())
        })
        .await?;
        crate::services::activity::operator_access_changed("admin.operator_role_changed", admin.id, &role);
    }
    console.success(format!("Admin role set to {role}"));
    Ok(0)
}
