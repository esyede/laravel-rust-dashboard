use laravel::model::model;
use laravel::time::Timestamp;

/// One slide of the member dashboard carousel.
#[model]
pub struct Banner {
    pub id: u64,
    pub title: String,
    pub link_url: Option<String>,
    pub image_file: String,
    pub image_mime: String,
    #[default]
    pub sort_order: i32,
    #[default]
    pub is_active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// An announcement for members. `published_at` NULL is a draft; a future time is scheduled.
#[model(table = "news")]
pub struct News {
    pub id: u64,
    pub title: String,
    pub body: String,
    /// `text` or `html`.
    #[default]
    pub format: String,
    pub published_at: Option<Timestamp>,
    #[default]
    pub views: u32,
    /// When members were notified (NULL = not yet).
    pub notified_at: Option<Timestamp>,
    /// The last user id notified, so a crashed fan-out resumes where it stopped.
    #[default]
    pub notify_cursor: u64,
    pub notify_lease_until: Option<Timestamp>,
    pub created_by: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A member opened an article (counted once per member).
#[model]
pub struct NewsRead {
    pub id: u64,
    pub news_id: u64,
    pub user_id: u64,
    pub created_at: Option<Timestamp>,
}
