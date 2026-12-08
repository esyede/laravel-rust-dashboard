use laravel::model::model;
use laravel::time::Timestamp;

/// One identity verification request. A user without any submission has no KYC status.
#[model]
pub struct KycSubmission {
    pub id: u64,
    pub user_id: u64,
    /// `pending`, `approved` or `rejected`.
    pub status: String,
    pub document_file: String,
    pub document_mime: String,
    pub selfie_file: String,
    pub selfie_mime: String,
    pub rejection_reason: Option<String>,
    pub reviewed_by: Option<u64>,
    pub reviewed_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// One member sign-in (I21).
#[model]
pub struct UserDevice {
    pub id: u64,
    pub user_id: u64,
    pub browser: String,
    pub os: String,
    /// "browser|os".
    pub fingerprint: String,
    pub user_agent: String,
    pub ip: String,
    #[serde(skip)]
    pub revoke_token_hash: Option<String>,
    pub last_seen_at: Option<Timestamp>,
    pub revoked_at: Option<Timestamp>,
    pub trusted_until: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A WebAuthn credential of a user or an admin (exactly one of the two is set).
#[model]
pub struct Passkey {
    pub id: u64,
    pub user_id: Option<u64>,
    pub admin_id: Option<u64>,
    pub name: String,
    pub credential_id: String,
    /// The JSON credential record (public key, sign count, flags).
    #[serde(skip)]
    pub credential: String,
    pub last_used_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// An address no mail is sent to: the mail server refused it for good.
#[model]
pub struct MailSuppression {
    pub id: u64,
    pub email: String,
    #[default]
    pub reason: String,
    pub created_at: Timestamp,
}
