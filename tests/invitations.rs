use app::models::{ActivityLog, Team, TeamInvitation, TeamUser, User};
use app::services::{auth, invitations, team};
use laravel::mail::{self, Message};
use laravel::model::create;
use laravel::testing::prelude::*;

async fn onboarded(email: &str) -> laravel::Result<User> {
    create!(User {
        name: "Taylor",
        email: email,
        locale: "en",
        terms_accepted_at: laravel::now()
    })
    .await
}

async fn owned_team(email: &str) -> laravel::Result<(Team, User)> {
    let mut owner = onboarded(email).await?;
    let team = team::create_team(&mut owner, "Acme").await?.expect("team");
    Ok((team, owner))
}

fn token_in(html: &str) -> String {
    let start = html.find("/invitations/").expect("invitation link") + "/invitations/".len();
    html[start..start + 64].to_string()
}

#[laravel::test]
async fn an_invitee_signs_up_from_the_mail_and_joins_with_the_given_role(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let mail = mail::fake();

    app.post(format!("/teams/{}/invitations", team.id))
        .acting_as(&owner)
        .form([("email", "New@Example.com"), ("role", "viewer")])
        .await
        .assert_session_has("flash.success", "invitation.sent")
        .assert_session_present("invite.link");

    let queued = mail.queued::<Message>();
    let invite = queued
        .iter()
        .find(|m| m.has_to("new@example.com"))
        .expect("invite mailed");
    let raw = token_in(invite.html().expect("html"));

    let landing = app.get(format!("/invitations/{raw}")).await;
    landing
        .assert_ok()
        .assert_see("Acme")
        .assert_see("Log in to accept")
        .assert_see(r#"href="/register""#);

    let link = auth::request_signup_link("new@example.com", "Newbie").await?;
    let signup = app
        .post(format!("/login/magic/{link}"))
        .with_cookies_from(&landing)
        .await;
    signup.assert_redirect_to(format!("/invitations/{raw}"));

    app.post(format!("/invitations/{raw}/accept"))
        .with_cookies_from(&signup)
        .await
        .assert_redirect_to(format!("/teams/{}/dashboard", team.id))
        .assert_session_has("flash.success", "invitation.accepted");

    let invitee = User::first_where(User::email.eq("new@example.com"))
        .await?
        .expect("registered");
    app.assert_database_has(
        "team_user",
        json!({ "team_id": team.id, "user_id": invitee.id, "role": "viewer" }),
    )
    .await;
    app.assert_database_has(
        "notifications",
        json!({ "user_id": owner.id, "type": "invite.accepted" }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn an_invitation_is_for_one_address_and_one_use(_app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let raw = invitations::invite(&owner, "owner", &team, "a@example.com", "editor")
        .await?
        .expect("invited");
    let mut other = onboarded("b@example.com").await?;
    let mut invitee = onboarded("a@example.com").await?;

    assert!(matches!(
        invitations::accept(&mut other, &raw).await?,
        Err(invitations::InvitationError::EmailMismatch)
    ));
    invitations::accept(&mut invitee, &raw).await?.expect("accepted");
    assert!(matches!(
        invitations::accept(&mut invitee, &raw).await?,
        Err(invitations::InvitationError::Used)
    ));
    assert_eq!(User::find_or_fail(invitee.id).await?.current_team_id, Some(team.id));
    Ok(())
}

#[laravel::test]
async fn expired_invitations_cannot_be_accepted(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let raw = invitations::invite(&owner, "owner", &team, "late@example.com", "editor")
        .await?
        .expect("invited");
    TeamInvitation::query()
        .update()
        .expires_at(laravel::now() - std::time::Duration::from_secs(60))
        .await?;
    let mut invitee = onboarded("late@example.com").await?;

    assert!(matches!(
        invitations::accept(&mut invitee, &raw).await?,
        Err(invitations::InvitationError::Expired)
    ));
    app.get(format!("/invitations/{raw}"))
        .await
        .assert_redirect_to("/")
        .assert_session_has("flash.error", "invitation.expired");
    Ok(())
}

#[laravel::test]
async fn the_seat_cap_counts_members_and_pending_invitations(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    for n in 0..4 {
        invitations::invite(&owner, "owner", &team, &format!("p{n}@example.com"), "editor")
            .await?
            .expect("invited");
    }
    let member = onboarded("m@example.com").await?;
    create!(TeamUser {
        team_id: team.id,
        user_id: member.id,
        role: "editor"
    })
    .await?;

    app.post(format!("/teams/{}/invitations", team.id))
        .acting_as(&owner)
        .form([("email", "sixth@example.com")])
        .await
        .assert_session_has("flash.error", "team.member_limit");
    app.assert_database_count("team_invitations", 4).await;
    Ok(())
}

#[laravel::test]
async fn duplicates_are_refused_but_members_of_other_teams_can_join(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let (own, busy) = owned_team("busy@example.com").await?;
    invitations::invite(&owner, "owner", &team, "twice@example.com", "editor")
        .await?
        .expect("invited");

    assert!(matches!(
        invitations::invite(&owner, "owner", &team, "TWICE@example.com", "editor").await?,
        Err(invitations::InvitationError::Pending)
    ));
    let raw = invitations::invite(&owner, "owner", &team, "busy@example.com", "editor")
        .await?
        .expect("a member of another team can be invited");
    app.get(format!("/invitations/{raw}"))
        .acting_as(&busy)
        .await
        .assert_ok()
        .assert_see("data-accept");
    app.post(format!("/invitations/{raw}/accept"))
        .acting_as(&busy)
        .await
        .assert_redirect_to(format!("/teams/{}/dashboard", team.id));

    assert_eq!(team::teams_of(&busy).await?.len(), 2);
    assert_eq!(team::role_in(&own, busy.id).await?.as_deref(), Some("owner"));
    let busy = User::find(busy.id).await?.expect("user");
    assert_eq!(busy.current_team_id, Some(team.id));
    assert!(matches!(
        invitations::invite(&owner, "owner", &team, "busy@example.com", "editor").await?,
        Err(invitations::InvitationError::AlreadyMember)
    ));
    Ok(())
}

#[laravel::test]
async fn admins_invite_editors_but_not_admins_and_viewers_cannot_invite(app: Application) -> laravel::Result<()> {
    let (team, _) = owned_team("owner@example.com").await?;
    let admin = onboarded("admin@example.com").await?;
    create!(TeamUser {
        team_id: team.id,
        user_id: admin.id,
        role: "admin"
    })
    .await?;
    let viewer = onboarded("viewer@example.com").await?;
    create!(TeamUser {
        team_id: team.id,
        user_id: viewer.id,
        role: "viewer"
    })
    .await?;
    let url = format!("/teams/{}/invitations", team.id);

    app.post(&url)
        .acting_as(&admin)
        .form([("email", "x@example.com"), ("role", "admin")])
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.post(&url)
        .acting_as(&admin)
        .form([("email", "x@example.com"), ("role", "Editor")])
        .await
        .assert_session_has("flash.success", "invitation.sent");
    let logged = ActivityLog::first_where(ActivityLog::action.eq("invite.create"))
        .await?
        .expect("logged");
    assert_eq!(logged.properties.unwrap()["role"], "editor");
    app.post(&url)
        .acting_as(&viewer)
        .form([("email", "y@example.com")])
        .await
        .assert_session_has("flash.error", "team.forbidden");
    app.get(format!("/teams/{}/settings/members", team.id))
        .acting_as(&viewer)
        .await
        .assert_ok()
        .assert_dont_see("data-invite");
    Ok(())
}

#[laravel::test]
async fn invitations_can_be_revoked_and_resent(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let old = invitations::invite(&owner, "owner", &team, "r@example.com", "editor")
        .await?
        .expect("invited");
    let invitation = TeamInvitation::first_where(TeamInvitation::email.eq("r@example.com"))
        .await?
        .expect("stored");
    let _mail = mail::fake();

    app.post(format!("/teams/{}/invitations/{}/resend", team.id, invitation.id))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.success", "invitation.resent");
    assert!(
        invitations::find_by_token(&old).await?.is_none(),
        "the old link stops working"
    );

    app.delete(format!("/teams/{}/invitations/{}", team.id, invitation.id))
        .acting_as(&owner)
        .await
        .assert_session_has("flash.success", "invitation.revoked");
    app.assert_database_empty("team_invitations").await;
    Ok(())
}

#[laravel::test]
async fn a_signed_in_stranger_sees_the_mismatch(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let raw = invitations::invite(&owner, "owner", &team, "a@example.com", "editor")
        .await?
        .expect("invited");
    let stranger = onboarded("z@example.com").await?;

    app.get(format!("/invitations/{raw}"))
        .acting_as(&stranger)
        .await
        .assert_ok()
        .assert_dont_see("data-accept");
    Ok(())
}

#[laravel::test]
async fn a_guest_can_decline_and_the_seat_is_freed(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let raw = invitations::invite(&owner, "owner", &team, "no@example.com", "editor")
        .await?
        .expect("invite");

    let page = app.get(format!("/invitations/{raw}")).await;
    page.assert_ok().assert_see("data-decline");
    app.post(format!("/invitations/{raw}/decline"))
        .with_cookies_from(&page)
        .await
        .assert_redirect_to("/login")
        .assert_session_has("flash.success", "invitation.declined")
        .assert_session_missing("login.intent");

    app.assert_database_missing("team_invitations", json!({ "email": "no@example.com" }))
        .await;
    app.assert_database_has(
        "notifications",
        json!({ "user_id": owner.id, "type": "invite.declined" }),
    )
    .await;
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "invite.decline", "actor_type": "system", "team_id": team.id }),
    )
    .await;
    app.post(format!("/invitations/{raw}/decline"))
        .await
        .assert_session_has("flash.error", "invitation.not_found");
    Ok(())
}

#[laravel::test]
async fn the_invitee_answers_from_the_in_app_notification_link(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let invitee = onboarded("in@example.com").await?;
    let stranger = onboarded("x@example.com").await?;
    invitations::invite(&owner, "owner", &team, "in@example.com", "editor")
        .await?
        .expect("invite");
    let invitation = app::models::TeamInvitation::first_where(app::models::TeamInvitation::email.eq("in@example.com"))
        .await?
        .expect("row");
    let path = format!("/invitations/received/{}", invitation.id);

    app.get(&path).acting_as(&stranger).await.assert_not_found();
    app.get(&path)
        .acting_as(&invitee)
        .await
        .assert_ok()
        .assert_see("data-accept")
        .assert_see("data-decline");
    app.post(format!("{path}/accept"))
        .acting_as(&invitee)
        .await
        .assert_redirect_to(format!("/teams/{}/dashboard", team.id));
    app.assert_database_has(
        "team_user",
        json!({ "team_id": team.id, "user_id": invitee.id, "role": "editor" }),
    )
    .await;
    app.assert_database_has(
        "activity_logs",
        json!({ "action": "invite.accept", "actor_id": invitee.id, "team_id": team.id }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn a_signed_in_invitee_who_declines_gets_a_team_of_their_own(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let invitee = onboarded("solo@example.com").await?;
    let raw = invitations::invite(&owner, "owner", &team, "solo@example.com", "editor")
        .await?
        .expect("invite");

    app.post(format!("/invitations/{raw}/decline"))
        .acting_as(&invitee)
        .await
        .assert_redirect_to("/dashboard");

    let membership = TeamUser::first_where(TeamUser::user_id.eq(invitee.id))
        .await?
        .expect("own team");
    assert_ne!(membership.team_id, team.id);
    assert_eq!(membership.role, "owner");
    Ok(())
}

#[laravel::test]
async fn starting_a_team_keeps_pending_invitations(_app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let mut invitee = onboarded("later@example.com").await?;
    let raw = invitations::invite(&owner, "owner", &team, "later@example.com", "editor")
        .await?
        .expect("invite");

    team::create_team(&mut invitee, "Mine").await?.expect("team");

    invitations::accept(&mut invitee, &raw).await?.expect("joined");
    assert_eq!(team::teams_of(&invitee).await?.len(), 2);
    Ok(())
}

#[laravel::test]
async fn a_plan_without_invitations_closes_the_invitation_routes(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let invitation = {
        let raw = invitations::invite(&owner, "owner", &team, "a@example.com", "editor")
            .await?
            .expect("invite");
        invitations::find_by_token(&raw).await?.expect("stored")
    };
    app::services::settings::update(&[("features.billing".into(), "true".into())])
        .await?
        .ok();
    create!(app::models::Plan {
        code: "free",
        name: "Free",
        is_active: true,
        is_default: true,
        entitlements: Some(r#"{"allows":{"invitations":false}}"#.to_string())
    })
    .await?;

    app.post(format!("/teams/{}/invitations", team.id))
        .acting_as(&owner)
        .form([("email", "b@example.com"), ("role", "editor")])
        .await
        .assert_forbidden();
    app.post(format!("/teams/{}/invitations/{}/resend", team.id, invitation.id))
        .acting_as(&owner)
        .await
        .assert_forbidden();
    app.delete(format!("/teams/{}/invitations/{}", team.id, invitation.id))
        .acting_as(&owner)
        .await
        .assert_forbidden();
    Ok(())
}

#[laravel::test]
async fn an_invitee_answers_before_onboarding(app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let invitee = create!(User {
        name: "",
        email: "fresh@example.com",
        locale: "en"
    })
    .await?;
    invitations::invite(&owner, "owner", &team, "fresh@example.com", "editor")
        .await?
        .expect("invite");
    let invitation = TeamInvitation::first_where(TeamInvitation::email.eq("fresh@example.com"))
        .await?
        .expect("row");
    let path = format!("/invitations/received/{}", invitation.id);

    app.get(&path).acting_as(&invitee).await.assert_ok();
    app.post(format!("{path}/accept")).acting_as(&invitee).await;
    app.assert_database_has(
        "team_user",
        json!({ "team_id": team.id, "user_id": invitee.id, "role": "editor" }),
    )
    .await;
    Ok(())
}

#[laravel::test]
async fn a_team_sends_a_limited_number_of_invitation_mails_a_day(_app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    app::services::settings::update(&[("limits.team_invites_per_day".into(), "2".into())])
        .await?
        .expect("saved");
    invitations::invite(&owner, "owner", &team, "a@example.com", "editor")
        .await?
        .expect("first");
    invitations::invite(&owner, "owner", &team, "b@example.com", "editor")
        .await?
        .expect("second");

    assert!(matches!(
        invitations::invite(&owner, "owner", &team, "c@example.com", "editor").await?,
        Err(invitations::InvitationError::DailyLimit)
    ));
    let pending = TeamInvitation::first_where(TeamInvitation::email.eq("a@example.com"))
        .await?
        .expect("pending");
    assert!(matches!(
        invitations::resend("owner", &team, pending).await?,
        Err(invitations::InvitationError::DailyLimit)
    ));
    Ok(())
}

#[laravel::test]
async fn a_member_joins_a_limited_number_of_teams(app: Application) -> laravel::Result<()> {
    app::services::settings::update(&[("limits.teams_joined_per_user".into(), "1".into())])
        .await?
        .expect("saved");
    let (first, first_owner) = owned_team("one@example.com").await?;
    let (second, second_owner) = owned_team("two@example.com").await?;
    let (_, mut member) = owned_team("member@example.com").await?;
    let raw = invitations::invite(&first_owner, "owner", &first, "member@example.com", "editor")
        .await?
        .expect("invite");
    invitations::accept(&mut member, &raw)
        .await?
        .expect("teams they own do not count");

    let raw = invitations::invite(&second_owner, "owner", &second, "member@example.com", "editor")
        .await?
        .expect("invite");
    app.get(format!("/invitations/{raw}"))
        .acting_as(&member)
        .await
        .assert_ok()
        .assert_see("data-join-limit")
        .assert_dont_see("data-accept");
    assert!(matches!(
        invitations::accept(&mut member, &raw).await?,
        Err(invitations::InvitationError::JoinLimit)
    ));
    assert_eq!(team::role_in(&second, member.id).await?, None);
    assert!(
        invitations::find_by_token(&raw)
            .await?
            .expect("still open")
            .accepted_at
            .is_none()
    );
    Ok(())
}

#[laravel::test]
async fn resending_an_invitation_accepted_meanwhile_renews_nothing(_app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    invitations::invite(&owner, "owner", &team, "late@example.com", "editor")
        .await?
        .expect("invite");
    let stale = TeamInvitation::first_where(TeamInvitation::email.eq("late@example.com"))
        .await?
        .expect("pending");
    laravel::model::update!(TeamInvitation::query().filter(TeamInvitation::id.eq(stale.id)) {
        accepted_at: laravel::now(),
    })
    .await?;

    assert!(matches!(
        invitations::resend("owner", &team, stale.clone()).await?,
        Err(invitations::InvitationError::Used)
    ));
    let row = TeamInvitation::find(stale.id).await?.expect("row");
    assert_eq!(row.token_hash, stale.token_hash);
    Ok(())
}

#[laravel::test]
async fn a_double_submitted_resend_renews_the_link_once(_app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    invitations::invite(&owner, "owner", &team, "twice@example.com", "editor")
        .await?
        .expect("invite");
    let loaded = TeamInvitation::first_where(TeamInvitation::email.eq("twice@example.com"))
        .await?
        .expect("pending");

    let (raw, _) = invitations::resend("owner", &team, loaded.clone())
        .await?
        .expect("first")
        .expect("renewed");
    assert!(
        invitations::resend("owner", &team, loaded)
            .await?
            .expect("second")
            .is_none()
    );
    assert!(invitations::find_by_token(&raw).await?.is_some());
    Ok(())
}

#[laravel::test]
async fn an_invite_loaded_before_resend_cannot_be_claimed(_app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@saas.test").await?;
    let mut member = onboarded("member@saas.test").await?;
    let raw = invitations::invite(&owner, "owner", &team, &member.email, "viewer")
        .await?
        .unwrap();
    let old = invitations::find_by_token(&raw).await?.unwrap();
    let (new, _) = invitations::resend("owner", &team, old.clone())
        .await?
        .unwrap()
        .unwrap();

    assert!(matches!(
        invitations::accept_invitation(&mut member, old).await?,
        Err(invitations::InvitationError::Used)
    ));
    assert_eq!(invitations::accept(&mut member, &new).await?.unwrap().id, team.id);
    Ok(())
}

#[laravel::test]
async fn an_expired_invitation_is_removed_not_revived_as_a_duplicate(_app: Application) -> laravel::Result<()> {
    let (team, owner) = owned_team("owner@example.com").await?;
    let expired_for = async |email: &str| -> laravel::Result<TeamInvitation> {
        invitations::invite(&owner, "owner", &team, email, "editor")
            .await?
            .expect("invite");
        let row = TeamInvitation::first_where(TeamInvitation::email.eq(email))
            .await?
            .expect("row");
        laravel::model::update!(TeamInvitation::query().filter(TeamInvitation::id.eq(row.id)) {
            expires_at: laravel::now() - std::time::Duration::from_secs(60),
        })
        .await?;
        Ok(TeamInvitation::find(row.id).await?.expect("row"))
    };

    let old = expired_for("again@example.com").await?;
    invitations::invite(&owner, "owner", &team, "again@example.com", "editor")
        .await?
        .expect("second invite");
    assert!(matches!(
        invitations::resend("owner", &team, old.clone()).await?,
        Err(invitations::InvitationError::Pending)
    ));

    let joined = expired_for("joined@example.com").await?;
    let member = onboarded("joined@example.com").await?;
    create!(TeamUser {
        team_id: team.id,
        user_id: member.id,
        role: "editor"
    })
    .await?;
    assert!(matches!(
        invitations::resend("owner", &team, joined).await?,
        Err(invitations::InvitationError::AlreadyMember)
    ));

    invitations::revoke("owner", &team, old.clone())
        .await?
        .expect("removed");
    assert!(TeamInvitation::find(old.id).await?.is_none());
    assert!(matches!(
        invitations::revoke("owner", &team, old).await?,
        Err(invitations::InvitationError::NotFound)
    ));
    Ok(())
}
