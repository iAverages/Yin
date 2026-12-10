use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use bot_core::{BotState, Error, raw};
use database::GuildSettingsRepository;
use twilight_http::routing::Route;
use twilight_interactions::command::CreateCommand;
use twilight_model::application::command::Command as CommandDefinition;
use twilight_model::gateway::event::Event;
use twilight_model::gateway::payload::incoming::GuildCreate;
use twilight_model::id::Id;
use twilight_model::id::marker::GuildMarker;

use crate::command::BoosterRoleCommand;
use crate::sync::GuildFeatures;

static REGISTERED: LazyLock<Mutex<HashMap<Id<GuildMarker>, GuildFeatures>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub async fn handle_event(state: &BotState, event: &Event) -> Result<(), Error> {
    let guild_id = match event {
        Event::GuildCreate(guild) if matches!(guild.as_ref(), GuildCreate::Available(_)) => {
            guild.id()
        }
        Event::GuildUpdate(guild) => guild.id,
        Event::GuildDelete(guild) => {
            REGISTERED.lock().unwrap().remove(&guild.id);
            return Ok(());
        }
        _ => return Ok(()),
    };
    let enabled = GuildSettingsRepository::new(&state.database)
        .find_by_guild_id(guild_id.get())
        .await?
        .is_some_and(|settings| settings.booster_roles_enabled);
    if enabled {
        register_command(state, guild_id).await?;
    }
    Ok(())
}

pub async fn register_command(state: &BotState, guild_id: Id<GuildMarker>) -> Result<(), Error> {
    let features = GuildFeatures::cached(state, guild_id);
    if REGISTERED.lock().unwrap().get(&guild_id) == Some(&features) {
        return Ok(());
    }

    raw::request(
        &state.http,
        &Route::CreateGuildCommand {
            application_id: state.application_id.get(),
            guild_id: guild_id.get(),
        },
        Some(&serde_json::to_value(definition(features))?),
    )
    .await?;

    REGISTERED.lock().unwrap().insert(guild_id, features);
    Ok(())
}

pub async fn unregister_command(state: &BotState, guild_id: Id<GuildMarker>) -> Result<(), Error> {
    REGISTERED.lock().unwrap().remove(&guild_id);

    let interaction = state.http.interaction(state.application_id);

    for command in interaction.guild_commands(guild_id).await?.models().await? {
        if command.name == BoosterRoleCommand::NAME
            && let Some(command_id) = command.id
        {
            interaction
                .delete_guild_command(guild_id, command_id)
                .await?;
        }
    }

    Ok(())
}

fn definition(features: GuildFeatures) -> CommandDefinition {
    let mut command: CommandDefinition = BoosterRoleCommand::create_command().into();
    let set = command
        .options
        .iter_mut()
        .find(|option| option.name == "set")
        .and_then(|option| option.options.as_mut());

    if let Some(options) = set {
        options.retain(|option| match option.name.as_str() {
            "gradient_color" | "holographic" => features.enhanced_colors,
            "emoji" | "image" | "remove_icon" => features.role_icons,
            _ => true,
        });
    }

    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(command: &CommandDefinition, subcommand: Option<&str>) -> Vec<String> {
        let options = match subcommand {
            Some(name) => command
                .options
                .iter()
                .find(|option| option.name == name)
                .and_then(|option| option.options.clone())
                .unwrap_or_default(),
            None => command.options.clone(),
        };
        options.into_iter().map(|option| option.name).collect()
    }

    #[test]
    fn servers_without_boost_features_only_get_name_and_color() {
        let command = definition(GuildFeatures::default());
        assert_eq!(names(&command, None), ["set", "view", "remove"]);
        assert_eq!(names(&command, Some("set")), ["name", "color"]);
    }

    #[test]
    fn servers_with_boost_features_get_every_option() {
        let command = definition(GuildFeatures {
            enhanced_colors: true,
            role_icons: true,
        });
        assert_eq!(names(&command, None), ["set", "view", "remove"]);
        assert_eq!(
            names(&command, Some("set")),
            [
                "name",
                "color",
                "gradient_color",
                "holographic",
                "emoji",
                "image",
                "remove_icon"
            ]
        );
    }
}
