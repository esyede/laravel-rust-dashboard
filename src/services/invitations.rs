//! Team invitations.

use laravel::db::{self, col};
use laravel::model::{create, update};
use laravel::rate_limit::{self, Limit};

use crate::models::{Team, TeamInvitation, TeamUser, User};
use crate::services::auth::{generate_token, hash_token, normalize_email};
use crate::services::entitlements;
use crate::services::notifications::notify;
use crate::services::settings::Settings;
use crate::services::team::{self, Permissions, ROLE_EDITOR};
use crate::support::sql::write_once;

/// Refusals; the message is the lang key shown to the member.
#[derive(Debug, thiserror::Error)]
pub enum InvitationError {
    #[error("invitation.not_found")]
    NotFound,
    #[error("invitation.expired")]
    Expired,
    #[error("invitation.used")]
    Used,
    #[error("invitation.email_mismatch")]
    EmailMismatch,
    #[error("invitation.pending")]
    Pending,
    #[error("invitation.already_member")]
    AlreadyMember,
    #[error("team.member_limit")]
    MemberLimit,
    #[error("invitation.daily_limit")]
    DailyLimit,
    #[error("invitation.join_limit")]
    JoinLimit,
    #[error("team.forbidden")]
    Forbidden,
    #[error("team.invalid_role")]
    InvalidRole,
}

type Outcome<T> = laravel::Result<Result<T, InvitationError>>;

pub fn expired(invitation: &TeamInvitation) -> bool {
    invitation.expires_at < laravel::time::Timestamp::from(laravel::now())
}

async fn ttl() -> laravel::Result<std::time::Duration> {
    let days = Settings::load().await?.int("invitations.expiry_days").max(0) as u64;
    Ok(std::time::Duration::from_secs(days * 24 * 60 * 60))
}

async fn invite_limit(team: &Team) -> laravel::Result<i64> {
    entitlements::team_limit(team, entitlements::LIMIT_TEAM_INVITES).await
}

/// Accepted non-owner members plus live pending invitations.
pub async fn slots_used(team: &Team) -> laravel::Result<i64> {
    let members = TeamUser::query()
        .filter(TeamUser::team_id.eq(team.id) & TeamUser::user_id.ne(team.owner_id))
        .count()
        .await?;
    let pending = TeamInvitation::query()
        .filter(
            TeamInvitation::team_id.eq(team.id)
                & TeamInvitation::accepted_at.is_null()
                & TeamInvitation::expires_at.is_future(),
        )
        .count()
        .await?;
    Ok((members + pending) as i64)
}

pub async fn pending(team: &Team) -> laravel::Result<Vec<TeamInvitation>> {
    TeamInvitation::query()
        .filter(TeamInvitation::team_id.eq(team.id) & TeamInvitation::accepted_at.is_null())
        .order_by(TeamInvitation::id)
        .get()
        .await
}

pub async fn pending_count(team: &Team) -> laravel::Result<u64> {
    TeamInvitation::query()
        .filter(TeamInvitation::team_id.eq(team.id) & TeamInvitation::accepted_at.is_null())
        .count()
        .await
}

/// Whether `email` already has an invitation to the team it can still accept.
async fn live_invitation(team: &Team, email: &str) -> laravel::Result<bool> {
    TeamInvitation::query()
        .filter(
            TeamInvitation::team_id.eq(team.id)
                & TeamInvitation::email.eq(email)
                & TeamInvitation::accepted_at.is_null()
                & TeamInvitation::expires_at.is_future(),
        )
        .exists()
        .await
}

pub async fn find_by_token(raw: &str) -> laravel::Result<Option<TeamInvitation>> {
    TeamInvitation::first_where(TeamInvitation::token_hash.eq(hash_token(raw))).await
}

/// Stores an invitation and returns the raw token for the link.
pub async fn invite(actor: &User, actor_role: &str, team: &Team, email: &str, role: &str) -> Outcome<String> {
    if !Permissions::of(actor_role).manage_members || !entitlements::team_allows(team, "invitations").await? {
        return Ok(Err(InvitationError::Forbidden));
    }
    let Some(role) = team::normalize_role(role) else {
        return Ok(Err(InvitationError::InvalidRole));
    };
    if !team::can_assign_role(actor_role, role) {
        return Ok(Err(InvitationError::Forbidden));
    }
    let email = normalize_email(email);
    let invitee = User::first_where(User::email.eq(&email)).await?;
    if let Some(invitee) = &invitee
        && team::role_in(team, invitee.id).await?.is_some()
    {
        return Ok(Err(InvitationError::AlreadyMember));
    }

    let (raw, hash) = generate_token();
    let expires_at = laravel::now() + ttl().await?;
    let limit = invite_limit(team).await?;
    let created = db::transaction(async |_tx| {
        // The team's row is locked so two invites cannot share the last seat
        // or both pass the duplicate check.
        db::table("teams")
            .filter(col("id").eq(team.id))
            .lock_for_update()
            .value::<u64>("id")
            .await?;
        if live_invitation(team, &email).await? {
            return Ok(Err(InvitationError::Pending));
        }
        if slots_used(team).await? >= limit {
            return Ok(Err(InvitationError::MemberLimit));
        }
        if !spend_daily_mail(team).await? {
            return Ok(Err(InvitationError::DailyLimit));
        }
        let invitation = create!(TeamInvitation {
            team_id: team.id,
            email: &email,
            role: role,
            token_hash: &hash,
            invited_by: actor.id,
            expires_at: expires_at,
        })
        .await?;
        Ok(Ok(invitation))
    })
    .await?;
    let invitation = match created {
        Ok(invitation) => invitation,
        Err(error) => return Ok(Err(error)),
    };

    if let Some(invitee) = invitee {
        let url = serde_json::json!({ "url": format!("/invitations/received/{}", invitation.id) });
        notify(&invitee, "invite.received", &[("team", team.name.clone())], Some(url)).await;
    }
    Ok(Ok(raw))
}

/// Takes one of the team's invitation mails for the last 24 hours
/// (`limits.team_invites_per_day`), so a team cannot be used to send spam.
async fn spend_daily_mail(team: &Team) -> laravel::Result<bool> {
    let per_day = Settings::load()
        .await?
        .int("limits.team_invites_per_day")
        .clamp(1, u32::MAX as i64) as u32;
    // The size is part of the key, so a changed setting starts a fresh bucket.
    let key = format!("invites:team:{per_day}:{}", team.id);
    Ok(rate_limit::attempt(&key, Limit::per_day(per_day)).await?.is_ok())
}

/// A fresh link and expiry; an expired invitation needs a free seat again.
/// `None` when another resend renewed it since it was loaded (a double
/// submit): that one's link is the live one, so nothing is sent again.
pub async fn resend(
    actor_role: &str,
    team: &Team,
    mut invitation: TeamInvitation,
) -> Outcome<Option<(String, TeamInvitation)>> {
    if !Permissions::of(actor_role).manage_members || invitation.team_id != team.id {
        return Ok(Err(InvitationError::Forbidden));
    }
    if invitation.accepted_at.is_some() {
        return Ok(Err(InvitationError::Used));
    }
    if !team::can_assign_role(actor_role, &invitation.role) {
        return Ok(Err(InvitationError::Forbidden));
    }
    let (raw, hash) = generate_token();
    let expires_at = laravel::time::Timestamp::from(laravel::now() + ttl().await?);
    let limit = invite_limit(team).await?;
    let renewed = db::transaction(async |_tx| {
        db::table("teams")
            .filter(col("id").eq(team.id))
            .lock_for_update()
            .value::<u64>("id")
            .await?;
        match TeamInvitation::find(invitation.id).await? {
            None => return Ok(Err(InvitationError::NotFound)),
            Some(row) if row.accepted_at.is_some() => return Ok(Err(InvitationError::Used)),
            Some(row) if row.token_hash != invitation.token_hash => return Ok(Ok(false)),
            Some(_) => {}
        }
        if expired(&invitation) {
            // The address may have been invited again, or have joined, since.
            if live_invitation(team, &invitation.email).await? {
                return Ok(Err(InvitationError::Pending));
            }
            if let Some(user) = User::first_where(User::email.eq(&invitation.email)).await?
                && team::role_in(team, user.id).await?.is_some()
            {
                return Ok(Err(InvitationError::AlreadyMember));
            }
            if slots_used(team).await? >= limit {
                return Ok(Err(InvitationError::MemberLimit));
            }
        }
        if !spend_daily_mail(team).await? {
            return Ok(Err(InvitationError::DailyLimit));
        }
        let updated = update!(TeamInvitation::query().filter(TeamInvitation::id.eq(invitation.id) & TeamInvitation::accepted_at.is_null()) {
            token_hash: &hash,
            expires_at: expires_at,
        })
        .await?;
        Ok(if updated == 0 { Err(InvitationError::Used) } else { Ok(true) })
    })
    .await?;
    match renewed {
        Err(error) => return Ok(Err(error)),
        Ok(false) => return Ok(Ok(None)),
        Ok(true) => {}
    }
    invitation.token_hash = hash;
    invitation.expires_at = expires_at;
    Ok(Ok(Some((raw, invitation))))
}

pub async fn revoke(actor_role: &str, team: &Team, invitation: TeamInvitation) -> Outcome<()> {
    if !Permissions::of(actor_role).manage_members || invitation.team_id != team.id {
        return Ok(Err(InvitationError::Forbidden));
    }
    if !team::can_manage_member(actor_role, &invitation.role) {
        return Ok(Err(InvitationError::Forbidden));
    }
    // Expired ones too: the members page lists them with the same button.
    let deleted = write_once(
        TeamInvitation::query()
            .filter(
                TeamInvitation::id.eq(invitation.id)
                    & TeamInvitation::accepted_at.is_null()
                    & TeamInvitation::token_hash.eq(&invitation.token_hash),
            )
            .delete(),
    )
    .await?;
    Ok(if deleted == 0 {
        Err(InvitationError::NotFound)
    } else {
        Ok(())
    })
}

/// The invitee says no: the invitation is dropped and its seat freed.
pub async fn decline(raw: &str) -> Outcome<TeamInvitation> {
    let Some(invitation) = find_by_token(raw).await? else {
        return Ok(Err(InvitationError::NotFound));
    };
    decline_invitation(invitation).await
}

/// The in-app copy of an invitation (from the notification): by id, and only
/// for the invitee, since no token is kept for it.
pub async fn received(user: &User, id: u64) -> laravel::Result<Option<TeamInvitation>> {
    Ok(TeamInvitation::find(id)
        .await?
        .filter(|invitation| normalize_email(&invitation.email) == normalize_email(&user.email)))
}

pub async fn decline_invitation(invitation: TeamInvitation) -> Outcome<TeamInvitation> {
    if invitation.accepted_at.is_some() {
        return Ok(Err(InvitationError::Used));
    }
    if expired(&invitation) {
        return Ok(Err(InvitationError::Expired));
    }
    if !drop(&invitation).await? {
        return Ok(Err(InvitationError::Used));
    }
    Ok(Ok(invitation))
}

/// Deletes one pending invitation and tells its inviter; false when a
/// concurrent accept claimed it first (the inviter must not hear
/// "declined").
async fn drop(invitation: &TeamInvitation) -> laravel::Result<bool> {
    let deleted = write_once(
        TeamInvitation::query()
            .filter(
                TeamInvitation::id.eq(invitation.id)
                    & TeamInvitation::accepted_at.is_null()
                    & TeamInvitation::token_hash.eq(&invitation.token_hash)
                    & TeamInvitation::expires_at.gt(laravel::now()),
            )
            .delete(),
    )
    .await?;
    if deleted == 0 {
        return Ok(false);
    }
    if let (Some(inviter), Some(team)) = (
        User::find(invitation.invited_by).await?,
        Team::find(invitation.team_id).await?,
    ) {
        let url = serde_json::json!({ "url": format!("/teams/{}/settings/members", team.id) });
        notify(
            &inviter,
            "invite.declined",
            &[("email", invitation.email.clone()), ("team", team.name.clone())],
            Some(url),
        )
        .await;
    }
    Ok(true)
}

/// Whether a live invitation waits for `email` (such a user joins by link
/// instead of getting a team of their own).
pub async fn has_pending_for(email: &str) -> laravel::Result<bool> {
    TeamInvitation::query()
        .filter(
            TeamInvitation::email.eq(normalize_email(email))
                & TeamInvitation::accepted_at.is_null()
                & TeamInvitation::expires_at.gt(laravel::now()),
        )
        .exists()
        .await
}

/// Joins `user` to the invitation's team, claiming it atomically and
/// re-checking the seat cap inside the transaction.
pub async fn accept(user: &mut User, raw: &str) -> Outcome<Team> {
    let Some(invitation) = find_by_token(raw).await? else {
        return Ok(Err(InvitationError::NotFound));
    };
    accept_invitation(user, invitation).await
}

pub async fn accept_invitation(user: &mut User, invitation: TeamInvitation) -> Outcome<Team> {
    if invitation.accepted_at.is_some() {
        return Ok(Err(InvitationError::Used));
    }
    if expired(&invitation) {
        return Ok(Err(InvitationError::Expired));
    }
    if normalize_email(&user.email) != normalize_email(&invitation.email) {
        return Ok(Err(InvitationError::EmailMismatch));
    }
    let Some(team) = Team::find(invitation.team_id).await? else {
        return Ok(Err(InvitationError::NotFound));
    };
    if team::role_in(&team, user.id).await?.is_some() {
        return Ok(Err(InvitationError::AlreadyMember));
    }
    let role = team::normalize_role(&invitation.role).unwrap_or(ROLE_EDITOR);
    let limit = invite_limit(&team).await?;

    let joined = db::transaction(async |_tx| {
        // The team's row is locked so two invitees accepting at once cannot
        // pass the seat limit, and the member's so two invitations accepted
        // at once cannot pass the join limit. Team first, as invite takes it.
        db::table("teams")
            .filter(col("id").eq(team.id))
            .lock_for_update()
            .value::<u64>("id")
            .await?;
        let Some(current) = User::query()
            .filter(User::id.eq(user.id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(Err(InvitationError::EmailMismatch));
        };
        if current.suspended_at.is_some() || normalize_email(&current.email) != normalize_email(&invitation.email) {
            return Ok(Err(InvitationError::EmailMismatch));
        }
        if !team::can_join_team(user).await? {
            return Ok(Err(InvitationError::JoinLimit));
        }
        let claimed = update!(TeamInvitation::query().filter(TeamInvitation::id.eq(invitation.id)
            & TeamInvitation::accepted_at.is_null() & TeamInvitation::token_hash.eq(&invitation.token_hash)
            & TeamInvitation::expires_at.gt(laravel::now())) {
            accepted_at: laravel::now(),
        })
        .await?;
        if claimed == 0 {
            return Ok(Err(InvitationError::Used));
        }
        let seated = TeamUser::query()
            .filter(TeamUser::team_id.eq(team.id) & TeamUser::user_id.ne(team.owner_id))
            .count()
            .await? as i64;
        if seated >= limit {
            return Err(laravel::Error::msg("team.member_limit"));
        }
        // unique(team_id, user_id) turns away a second accept meanwhile.
        if let Err(error) = create!(TeamUser {
            team_id: team.id,
            user_id: user.id,
            role: role
        })
        .await
        {
            if db::is_unique_violation(&error) {
                return Err(laravel::Error::msg("invitation.already_member"));
            }
            return Err(error);
        }
        update!(user {
            current_team_id: team.id
        })
        .await?;
        Ok(Ok(()))
    })
    .await;
    match joined {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Ok(Err(error)),
        Err(error) if error.to_string() == "team.member_limit" => return Ok(Err(InvitationError::MemberLimit)),
        Err(error) if error.to_string() == "invitation.already_member" => {
            return Ok(Err(InvitationError::AlreadyMember));
        }
        Err(error) => return Err(error),
    }

    let name = if user.name.is_empty() {
        user.email.clone()
    } else {
        user.name.clone()
    };
    if let Some(inviter) = User::find(invitation.invited_by).await? {
        let url = serde_json::json!({ "url": format!("/teams/{}/dashboard", team.id) });
        notify(
            &inviter,
            "invite.accepted",
            &[("name", name.clone()), ("team", team.name.clone())],
            Some(url),
        )
        .await;
    }
    if let Some(owner) = User::find(team.owner_id).await? {
        let url = serde_json::json!({ "url": format!("/teams/{}/settings/members", team.id) });
        notify(
            &owner,
            "member.joined",
            &[("name", name), ("team", team.name.clone())],
            Some(url),
        )
        .await;
    }
    Ok(Ok(team))
}
