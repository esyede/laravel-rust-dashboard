use laravel::db::{col, values};
use laravel::time::{SignedDuration, Timestamp};
use serde_json::json;

use super::people::cast;
use super::{Demo, created, dated, day_span, mark, mins, missing, refused, stamp};
use crate::models::{ApiToken, Team, TeamInvitation, TeamUser, User};
use crate::services::invitations;
use crate::services::team::{self, ROLE_ADMIN, ROLE_EDITOR, ROLE_VIEWER};

impl Demo {
    /// Plays the team stories through the real services: invitations
    /// accepted, declined, revoked, expired and still pending; role changes;
    /// a member removed (their API token revoked with it), one who left, a
    /// team deleted under its member; a team at its seat cap (I4).
    pub(super) fn plan_teams(&mut self) {
        // Acme Inc — every role, a renamed team, a removed admin.
        self.found("acme", "demo", "Acme", None);
        let renamed = self.joined_at("demo") + day_span(1);
        self.rename("acme", "demo", "Acme Inc", renamed);
        self.join("acme", "demo", "budi", ROLE_ADMIN);
        self.join("acme", "demo", "citra", ROLE_EDITOR);
        self.join("acme", "budi", "dimas", ROLE_EDITOR);
        self.join("acme", "demo", "eko", ROLE_ADMIN);
        let at = self.ago(50, 10, 15);
        self.set_role("acme", "demo", "dimas", ROLE_VIEWER, at);
        let at = self.ago(45, 11, 0);
        self.remove("acme", "demo", "eko", at);
        let at = self.ago(12, 13, 0);
        self.send_invite("acme", "budi", "old.contact@saas.test", ROLE_VIEWER, at, true);
        let at = self.ago(2, 16, 20);
        self.send_invite("acme", "demo", "newbie@saas.test", ROLE_EDITOR, at, true);

        // Globex Corp — five invited seats: at the default cap.
        self.found("globex", "hana", "Globex Corp", None);
        for (member, role) in [
            ("ivan", ROLE_VIEWER),
            ("joko", ROLE_EDITOR),
            ("kiki", ROLE_VIEWER),
            ("lina", ROLE_VIEWER),
            ("mira", ROLE_EDITOR),
        ] {
            self.join("globex", "hana", member, role);
        }
        let at = self.ago(55, 9, 40);
        self.set_role("globex", "hana", "ivan", ROLE_ADMIN, at);

        // Initech — a member who left; an invitation waiting for an existing user.
        self.found("initech", "nina", "Initech", None);
        self.join("initech", "nina", "oscar", ROLE_VIEWER);
        self.join("initech", "nina", "fajar", ROLE_EDITOR);
        let at = self.ago(12, 17, 30);
        self.leave("initech", "fajar", at);
        let at = self.ago(3, 10, 5);
        self.send_invite("initech", "nina", "putri@saas.test", ROLE_EDITOR, at, true);

        // Umbrella Labs.
        self.found("umbrella", "rudi", "Umbrella Labs", None);
        self.join("umbrella", "rudi", "yusuf", ROLE_EDITOR);
        self.join("umbrella", "rudi", "zaki", ROLE_VIEWER);

        // Stark Studio — Putri declined their invitation.
        self.found("stark", "sinta", "Stark Studio", None);
        self.join("stark", "sinta", "teguh", ROLE_VIEWER);
        let (invited, declined) = (self.ago(6, 11, 0), self.ago(5, 19, 45));
        self.decline("stark", "sinta", "putri", invited, declined);

        // Wayne Enterprises — an invitation revoked before it was used.
        self.found("wayne", "tono", "Wayne Enterprises", None);
        self.join("wayne", "tono", "umar", ROLE_ADMIN);
        self.join("wayne", "tono", "vera", ROLE_VIEWER);
        let (invited, revoked) = (self.ago(20, 10, 0), self.ago(18, 15, 20));
        self.revoke("wayne", "tono", "contractor@saas.test", invited, revoked);

        // Gilang deleted his first team (Wulan lost her seat), then began again.
        self.found("gilang-temp", "gilang", "Gilang Temp", None);
        self.join("gilang-temp", "gilang", "wulan", ROLE_EDITOR);
        let at = self.ago(30, 20, 0);
        self.delete_team("gilang-temp", "gilang", at);
        let at = self.ago(29, 9, 0);
        self.found("gilang", "gilang", "Gilang Studio", Some(at));
        self.join("gilang", "gilang", "xena", ROLE_VIEWER);

        // Free teams without billing history.
        self.found("sinar", "agus", "Sinar Jaya Logistik", None);
        self.join("sinar", "agus", "bella", ROLE_EDITOR);
        self.join("sinar", "agus", "cahyo", ROLE_VIEWER);
        self.join("sinar", "agus", "edo", ROLE_VIEWER);
        self.found("pelita", "dewi", "Pelita Edu", None);
        self.join("pelita", "dewi", "rina", ROLE_EDITOR);
        self.found("arunika", "fitri", "Arunika Studio", None);
        self.join("arunika", "fitri", "galih", ROLE_EDITOR);
        self.join("arunika", "fitri", "hesti", ROLE_ADMIN);
        self.join("arunika", "hesti", "irfan", ROLE_VIEWER);
        self.found("bumi", "jessica", "Bumi Hijau Farm", None);
        self.join("bumi", "jessica", "kevin", ROLE_EDITOR);
    }

    /// The owner creates their team right after signing up, or `when`.
    fn found(&mut self, team_key: &'static str, owner_key: &'static str, name: &'static str, when: Option<Timestamp>) {
        let at = when.unwrap_or(self.joined_at(owner_key) + mins(10));
        self.team_at.insert(team_key, at);
        self.at(at, move |d| {
            Box::pin(async move {
                let mut owner = d.user(owner_key).await?;
                let team = team::create_team(&mut owner, name)
                    .await?
                    .map_err(|error| refused(format!("create team {name}"), error))?;
                created("teams", team.id, at).await?;
                stamp_membership(&team, &owner, at).await?;
                d.teams.insert(team_key, team.id);
                let who = d.as_user(owner_key)?;
                d.log(who, "team.create", Some(("team", team.id)), Some(team.id), None, at)
                    .await
            })
        });
    }

    fn rename(&mut self, team_key: &'static str, actor_key: &'static str, name: &'static str, at: Timestamp) {
        self.at(at, move |d| {
            Box::pin(async move {
                let mut team = d.team(team_key).await?;
                let role = role_of(&team, d.user_id(actor_key)?).await?;
                team::rename_team(&role, &mut team, name)
                    .await?
                    .map_err(|error| refused(format!("rename {}", team.name), error))?;
                stamp("teams", team.id, values! { updated_at: at }).await?;
                let who = d.as_user(actor_key)?;
                d.log(who, "team.rename", Some(("team", team.id)), Some(team.id), None, at)
                    .await
            })
        });
    }

    /// Invited the day before signing up (no account yet, so no in-app
    /// invitation), then the new account accepts the link (I3).
    fn join(&mut self, team_key: &'static str, inviter_key: &'static str, user_key: &'static str, role: &'static str) {
        let accepted = self.joined_at(user_key) + mins(4);
        let floor = self.team_at[team_key] + mins(30);
        let invited = (accepted - SignedDuration::from_hours(20)).max(floor);
        let email = cast(user_key).email;
        self.at(invited, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let inviter = d.user(inviter_key).await?;
                let role_of_inviter = role_of(&team, inviter.id).await?;
                let mark = mark().await?;
                let raw = invitations::invite(&inviter, &role_of_inviter, &team, email, role)
                    .await?
                    .map_err(|error| refused(format!("invite {email} to {}", team.name), error))?;
                dated(mark, invited).await?;
                if let Some(invitation) = invitation_for(&team, email).await? {
                    created("team_invitations", invitation.id, invited).await?;
                }
                d.links.insert((team_key, user_key), raw);
                let who = d.as_user(inviter_key)?;
                let props = json!({ "email": email, "role": role });
                d.log(
                    who,
                    "invite.create",
                    Some(("team", team.id)),
                    Some(team.id),
                    Some(props),
                    invited,
                )
                .await
            })
        });
        self.at(accepted, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let mut user = d.user(user_key).await?;
                let raw = d
                    .links
                    .remove(&(team_key, user_key))
                    .ok_or_else(|| missing("invitation link"))?;
                let mark = mark().await?;
                invitations::accept(&mut user, &raw)
                    .await?
                    .map_err(|error| refused(format!("accept {email} into {}", team.name), error))?;
                dated(mark, accepted).await?;
                if let Some(invitation) = invitation_for(&team, email).await? {
                    let values = values! {
                        updated_at: accepted,
                        expires_at: invited + day_span(7),
                        accepted_at: accepted,
                    };
                    stamp("team_invitations", invitation.id, values).await?;
                }
                stamp_membership(&team, &user, accepted).await?;
                let who = d.as_user(user_key)?;
                d.log(
                    who,
                    "invite.accept",
                    Some(("team", team.id)),
                    Some(team.id),
                    None,
                    accepted,
                )
                .await
            })
        });
    }

    /// Stores an invitation. With `settle` its expiry moves back with it (one
    /// sent more than 7 days ago has expired); without, something is done
    /// with it later and the services check expiry against now.
    fn send_invite(
        &mut self,
        team_key: &'static str,
        inviter_key: &'static str,
        email: &'static str,
        role: &'static str,
        at: Timestamp,
        settle: bool,
    ) {
        self.at(at, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let inviter = d.user(inviter_key).await?;
                let role_of_inviter = role_of(&team, inviter.id).await?;
                let mark = mark().await?;
                invitations::invite(&inviter, &role_of_inviter, &team, email, role)
                    .await?
                    .map_err(|error| refused(format!("invite {email} to {}", team.name), error))?;
                dated(mark, at).await?;
                if let Some(invitation) = invitation_for(&team, email).await? {
                    created("team_invitations", invitation.id, at).await?;
                    if settle {
                        stamp(
                            "team_invitations",
                            invitation.id,
                            values! { expires_at: at + day_span(7) },
                        )
                        .await?;
                    }
                }
                let who = d.as_user(inviter_key)?;
                let props = json!({ "email": email, "role": role });
                d.log(
                    who,
                    "invite.create",
                    Some(("team", team.id)),
                    Some(team.id),
                    Some(props),
                    at,
                )
                .await
            })
        });
    }

    /// An existing user turns an invitation down from their inbox.
    fn decline(
        &mut self,
        team_key: &'static str,
        inviter_key: &'static str,
        user_key: &'static str,
        invited: Timestamp,
        declined: Timestamp,
    ) {
        self.send_invite(team_key, inviter_key, cast(user_key).email, ROLE_VIEWER, invited, false);
        self.at(declined, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let user = d.user(user_key).await?;
                let invitation = invitation_for(&team, &user.email)
                    .await?
                    .ok_or_else(|| missing("invitation to decline"))?;
                mark_read(&user, "invite.received", declined).await?;
                let mark = mark().await?;
                let received = invitations::received(&user, invitation.id)
                    .await?
                    .ok_or_else(|| missing("received invitation"))?;
                invitations::decline_invitation(received)
                    .await?
                    .map_err(|error| refused(format!("decline {}", team.name), error))?;
                dated(mark, declined).await?;
                let who = d.as_user(user_key)?;
                let props = json!({ "email": user.email });
                d.log(
                    who,
                    "invite.decline",
                    Some(("team", team.id)),
                    Some(team.id),
                    Some(props),
                    declined,
                )
                .await
            })
        });
    }

    /// The inviter withdraws an invitation before it is used.
    fn revoke(
        &mut self,
        team_key: &'static str,
        inviter_key: &'static str,
        email: &'static str,
        invited: Timestamp,
        revoked: Timestamp,
    ) {
        self.send_invite(team_key, inviter_key, email, ROLE_VIEWER, invited, false);
        self.at(revoked, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let invitation = invitation_for(&team, email)
                    .await?
                    .ok_or_else(|| missing("invitation to revoke"))?;
                let role = role_of(&team, d.user_id(inviter_key)?).await?;
                invitations::revoke(&role, &team, invitation)
                    .await?
                    .map_err(|error| refused(format!("revoke {email}"), error))?;
                let who = d.as_user(inviter_key)?;
                let props = json!({ "email": email });
                d.log(
                    who,
                    "invite.revoke",
                    Some(("team", team.id)),
                    Some(team.id),
                    Some(props),
                    revoked,
                )
                .await
            })
        });
    }

    fn set_role(
        &mut self,
        team_key: &'static str,
        actor_key: &'static str,
        member_key: &'static str,
        role: &'static str,
        at: Timestamp,
    ) {
        self.at(at, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let (actor, member) = (d.user(actor_key).await?, d.user(member_key).await?);
                let mark = mark().await?;
                team::set_role(&actor, &team, &member, role)
                    .await?
                    .map_err(|error| refused(format!("set role of {}", member.email), error))?;
                dated(mark, at).await?;
                if let Some(id) = membership_id(&team, &member).await? {
                    stamp("team_user", id, values! { updated_at: at }).await?;
                }
                let who = d.as_user(actor_key)?;
                let props = json!({ "role": role });
                d.log(
                    who,
                    "member.permissions_changed",
                    Some(("user", member.id)),
                    Some(team.id),
                    Some(props),
                    at,
                )
                .await
            })
        });
    }

    /// The owner removes a member; their API tokens for the team are revoked
    /// with the membership (I15).
    fn remove(&mut self, team_key: &'static str, actor_key: &'static str, member_key: &'static str, at: Timestamp) {
        self.at(at, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let member = d.user(member_key).await?;
                let live = ApiToken::query()
                    .filter(
                        ApiToken::user_id.eq(member.id)
                            & ApiToken::team_id.eq(team.id)
                            & ApiToken::revoked_at.is_null(),
                    )
                    .get()
                    .await?;
                let role = role_of(&team, d.user_id(actor_key)?).await?;
                let mark = mark().await?;
                team::remove_member(&role, &team, &member)
                    .await?
                    .map_err(|error| refused(format!("remove {}", member.email), error))?;
                dated(mark, at).await?;
                for token in live {
                    stamp("api_tokens", token.id, values! { revoked_at: at }).await?;
                }
                Ok(())
            })
        });
    }

    /// A member leaves on their own; the owner is told.
    fn leave(&mut self, team_key: &'static str, member_key: &'static str, at: Timestamp) {
        self.at(at, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let member = d.user(member_key).await?;
                let mark = mark().await?;
                team::leave_team(&member, &team)
                    .await?
                    .map_err(|error| refused(format!("leave {}", team.name), error))?;
                dated(mark, at).await
            })
        });
    }

    /// The owner deletes the team; every member is told.
    fn delete_team(&mut self, team_key: &'static str, owner_key: &'static str, at: Timestamp) {
        self.at(at, move |d| {
            Box::pin(async move {
                let team = d.team(team_key).await?;
                let who = d.as_user(owner_key)?;
                d.log(who, "team.delete", Some(("team", team.id)), Some(team.id), None, at)
                    .await?;
                let owner = d.user(owner_key).await?;
                let name = team.name.clone();
                let mark = mark().await?;
                team::delete_team(&owner, team)
                    .await?
                    .map_err(|error| refused(format!("delete {name}"), error))?;
                dated(mark, at).await?;
                d.teams.remove(team_key);
                Ok(())
            })
        });
    }
}

async fn role_of(team: &Team, user_id: u64) -> laravel::Result<String> {
    Ok(team::role_in(team, user_id).await?.unwrap_or_default())
}

async fn invitation_for(team: &Team, email: &str) -> laravel::Result<Option<TeamInvitation>> {
    TeamInvitation::query()
        .filter(TeamInvitation::team_id.eq(team.id) & TeamInvitation::email.eq(email))
        .order_by(TeamInvitation::id.desc())
        .first()
        .await
}

async fn membership_id(team: &Team, user: &User) -> laravel::Result<Option<u64>> {
    Ok(
        TeamUser::first_where(TeamUser::team_id.eq(team.id) & TeamUser::user_id.eq(user.id))
            .await?
            .map(|row| row.id),
    )
}

async fn stamp_membership(team: &Team, user: &User, at: Timestamp) -> laravel::Result<()> {
    match membership_id(team, user).await? {
        Some(id) => created("team_user", id, at).await,
        None => Ok(()),
    }
}

/// Marks the user's notifications of `kind`, stored by `at`, read at `at`.
async fn mark_read(user: &User, kind: &str, at: Timestamp) -> laravel::Result<()> {
    laravel::db::table("notifications")
        .filter(col("user_id").eq(user.id) & col("type").eq(kind) & col("read_at").is_null() & col("created_at").le(at))
        .update(values! { read_at: at })
        .await?;
    Ok(())
}
