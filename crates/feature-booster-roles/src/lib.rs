mod admin;
mod command;
mod lifecycle;
mod registration;
mod sync;

use bot_core::command::Command;
use bot_core::{BotState, Error};
use database::{BoosterRole, BoosterRoleRepository};
use tokio::sync::{Mutex, MutexGuard};
use twilight_http::api_error::ApiError;
use twilight_http::error::ErrorType;
use twilight_model::gateway::event::Event;
use twilight_model::id::Id;
use twilight_model::id::marker::GuildMarker;

pub use admin::{BoosterRolesCommand, run as run_admin};

const UNKNOWN_ROLE: u64 = 10011;

static SYNC: Mutex<()> = Mutex::const_new(());

pub fn commands() -> Vec<Command> {
    vec![
        Command::slash::<command::BoosterRoleCommand>(command::run)
            .ephemeral()
            .per_guild(),
    ]
}

pub async fn handle_event(state: &BotState, event: &Event) -> Result<(), Error> {
    let registered = registration::handle_event(state, event).await;
    lifecycle::handle_event(state, event).await?;
    registered
}

async fn sync_lock() -> MutexGuard<'static, ()> {
    SYNC.lock().await
}

async fn remove_role(state: &BotState, role: &BoosterRole) -> Result<(), Error> {
    delete_discord_role(state, role).await?;

    BoosterRoleRepository::new(&state.database)
        .set_role_id(role.guild_id, role.user_id, None)
        .await?;

    Ok(())
}

async fn delete_discord_role(state: &BotState, role: &BoosterRole) -> Result<(), Error> {
    let Some(role_id) = role.role_id else {
        return Ok(());
    };

    match state
        .http
        .delete_role(Id::new(role.guild_id), Id::new(role_id))
        .await
    {
        Err(error) if !is_unknown_role(error.kind()) => Err(error.into()),
        _ => Ok(()),
    }
}

fn is_unknown_role(error: &ErrorType) -> bool {
    api_error_code(error) == Some(UNKNOWN_ROLE)
}

fn api_error_code(error: &ErrorType) -> Option<u64> {
    match error {
        ErrorType::Response {
            error: ApiError::General(general),
            ..
        } => Some(general.code),
        _ => None,
    }
}

fn bot_top_position(state: &BotState, guild_id: Id<GuildMarker>) -> Option<i64> {
    let bot_id = state.cache.current_user()?.id;
    let member = state.cache.member(guild_id, bot_id)?;

    member
        .roles()
        .iter()
        .filter_map(|role_id| state.cache.role(*role_id).map(|role| role.position))
        .max()
}
