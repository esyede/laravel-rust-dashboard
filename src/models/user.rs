use laravel::auth::{Authenticatable, UserProvider};
use laravel::container::singleton;
use laravel::crypt::Encrypted;
use laravel::db::Json;
use laravel::hash::PasswordHash;
use laravel::model::{Faker, IntoCreate, create, factory, model, update};
use laravel::time::Timestamp;

/// A member. Members sign in without a password (magic links, then TOTP or a passkey), so the
/// table has no `password` or `remember_token` column and `Users` below is the session guard's
/// provider instead of `model::Users<User>`.
#[model]
pub struct User {
    pub id: u64,
    #[default]
    pub name: String,
    pub email: String,
    #[default]
    pub locale: String,
    /// The member's display timezone (IANA); "" follows the app.
    #[default]
    pub timezone: String,
    pub current_team_id: Option<u64>,
    pub email_verified_at: Option<Timestamp>,
    pub last_login_at: Option<Timestamp>,
    pub suspended_at: Option<Timestamp>,
    pub terms_accepted_at: Option<Timestamp>,
    #[serde(skip)]
    pub totp_secret: Option<Encrypted<String>>,
    pub totp_confirmed_at: Option<Timestamp>,
    /// SHA-256 hashes of the unused recovery codes.
    #[serde(skip)]
    pub recovery_codes: Option<Json<Vec<String>>>,
    /// Only the two-factor service moves it, atomically with a query update.
    #[default]
    #[serde(skip)]
    pub totp_last_step: i64,
    /// Set once, when the member's first trial starts.
    pub trial_used_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl User {
    /// The name members see: the member's name, else their address.
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() { &self.email } else { &self.name }
    }
}

impl Authenticatable for User {
    type Id = u64;

    fn auth_id(&self) -> u64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

/// The session guard's user provider for passwordless members.
pub struct Users;

#[singleton]
async fn users() -> laravel::Result<Users> {
    Ok(Users)
}

impl UserProvider for Users {
    type User = User;

    /// A suspension ends live sessions at the next request.
    async fn find(&self, id: &u64) -> laravel::Result<Option<User>> {
        User::first_where(User::id.eq(*id) & User::suspended_at.is_null()).await
    }

    async fn find_for_login(&self, email: &str) -> laravel::Result<Option<User>> {
        User::first_where(User::email.eq(email.to_lowercase())).await
    }

    async fn update_password(&self, _: &User, _: &PasswordHash) -> laravel::Result<()> {
        Err(laravel::Error::msg(
            "users sign in without a password: there is no password column",
        ))
    }

    /// Logout rotates the remember token; members have none, so there is nothing to rotate.
    async fn update_remember_token(&self, _: &User, _: &str) -> laravel::Result<()> {
        Ok(())
    }

    async fn mark_email_as_verified(&self, user: &User) -> laravel::Result<()> {
        let mut user = user.clone();
        update!(user {
            email_verified_at: laravel::now()
        })
        .await?;
        Ok(())
    }
}

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        create!(User {
            name: fake.name(),
            email: fake.unique().email(),
            email_verified_at: laravel::now(),
        })
    }

    pub fn unverified(self) -> Self {
        self.state(|user, _| user.email_verified_at(None::<Timestamp>))
    }
}
