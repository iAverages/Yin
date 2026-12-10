use bot_core::{BotState, Error};
use database::{BoosterRole, BoosterRoleRepository, GuildSettingsRepository};
use twilight_model::gateway::event::Event;
use twilight_model::gateway::payload::incoming::GuildCreate;
use twilight_model::id::Id;
use twilight_model::id::marker::{GuildMarker, UserMarker};

use crate::sync::sync_role;
use crate::{api_error_code, remove_role, sync_lock};

const UNKNOWN_MEMBER: u64 = 10007;

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Create,
    Remove,
    Nothing,
}

fn action(eligible: bool, has_role: bool) -> Action {
    match (eligible, has_role) {
        (true, false) => Action::Create,
        (false, true) => Action::Remove,
        _ => Action::Nothing,
    }
}

pub async fn handle_event(state: &BotState, event: &Event) -> Result<(), Error> {
    match event {
        Event::MemberUpdate(member) => {
            update(
                state,
                member.guild_id,
                member.user.id,
                Some(member.premium_since.is_some()),
            )
            .await
        }
        Event::MemberRemove(member) => update(state, member.guild_id, member.user.id, None).await,
        Event::GuildCreate(guild) if matches!(guild.as_ref(), GuildCreate::Available(_)) => {
            reconcile(state, guild.id()).await
        }
        _ => Ok(()),
    }
}

async fn update(
    state: &BotState,
    guild_id: Id<GuildMarker>,
    user_id: Id<UserMarker>,
    boosting: Option<bool>,
) -> Result<(), Error> {
    let repository = BoosterRoleRepository::new(&state.database);

    if repository
        .find(guild_id.get(), user_id.get())
        .await?
        .is_none()
    {
        return Ok(());
    }

    let eligible = match boosting {
        Some(boosting) => boosting || repository.is_granted(guild_id.get(), user_id.get()).await?,
        None => false,
    };

    let _lock = sync_lock().await;

    let Some(role) = repository.find(guild_id.get(), user_id.get()).await? else {
        return Ok(());
    };

    apply(state, &role, eligible).await
}

pub(crate) async fn reconcile(state: &BotState, guild_id: Id<GuildMarker>) -> Result<(), Error> {
    if !enabled(state, guild_id).await? {
        return Ok(());
    }

    let repository = BoosterRoleRepository::new(&state.database);

    for role in repository.list(guild_id.get()).await? {
        refresh(state, guild_id, Id::new(role.user_id)).await?;
    }

    Ok(())
}

pub(crate) async fn refresh(
    state: &BotState,
    guild_id: Id<GuildMarker>,
    user_id: Id<UserMarker>,
) -> Result<(), Error> {
    let repository = BoosterRoleRepository::new(&state.database);
    let granted = repository.is_granted(guild_id.get(), user_id.get()).await?;

    let eligible = match state.http.guild_member(guild_id, user_id).await {
        Ok(response) => granted || response.model().await?.premium_since.is_some(),
        Err(error) if api_error_code(error.kind()) == Some(UNKNOWN_MEMBER) => false,
        Err(error) => return Err(error.into()),
    };

    let _lock = sync_lock().await;
    if let Some(role) = repository.find(guild_id.get(), user_id.get()).await? {
        apply(state, &role, eligible).await?;
    }

    Ok(())
}

async fn apply(state: &BotState, role: &BoosterRole, eligible: bool) -> Result<(), Error> {
    match action(eligible, role.role_id.is_some()) {
        Action::Create => {
            let settings = GuildSettingsRepository::new(&state.database)
                .find_by_guild_id(role.guild_id)
                .await?;

            let Some(settings) = settings.filter(|settings| settings.booster_roles_enabled) else {
                return Ok(());
            };

            let role_id = sync_role(state, role, settings.booster_role_anchor_id).await?;
            BoosterRoleRepository::new(&state.database)
                .set_role_id(role.guild_id, role.user_id, Some(role_id.get()))
                .await?;
        }
        Action::Remove => remove_role(state, role).await?,
        Action::Nothing => {}
    }

    Ok(())
}

async fn enabled(state: &BotState, guild_id: Id<GuildMarker>) -> Result<bool, Error> {
    Ok(GuildSettingsRepository::new(&state.database)
        .find_by_guild_id(guild_id.get())
        .await?
        .is_some_and(|settings| settings.booster_roles_enabled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligible_without_a_role_creates_one() {
        assert_eq!(action(true, false), Action::Create);
    }

    #[test]
    fn ineligible_with_a_role_removes_it() {
        assert_eq!(action(false, true), Action::Remove);
    }

    #[test]
    fn matching_states_do_nothing() {
        assert_eq!(action(true, true), Action::Nothing);
        assert_eq!(action(false, false), Action::Nothing);
    }
}
