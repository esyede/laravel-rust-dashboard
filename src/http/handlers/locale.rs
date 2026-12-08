//! `GET /locale/{locale}`: switches the language and goes back (M0-3).

use laravel::auth::Auth;
use laravel::model::update;
use laravel::prelude::*;

use crate::models::User;
use crate::support::lang;

pub async fn update(auth: Auth<User>, session: Session, Params(locale): Params<String>) -> laravel::Result<Redirect> {
    if !lang::LOCALES.contains(&locale.as_str()) {
        laravel::abort!(404);
    }
    session.put("locale", &locale);
    if let Some(mut user) = auth.user().await? {
        update!(user { locale: &locale }).await?;
    }
    Ok(Redirect::back())
}
