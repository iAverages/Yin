use bot_core::command::CommandContext;
use bot_core::response::{Embed, EmbedKind};
use bot_core::{BotState, Error};
use database::{BoosterRoleRepository, GuildSettingsRepository};
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::id::Id;
use twilight_model::id::marker::{GuildMarker, RoleMarker, UserMarker};

use crate::{bot_top_position, delete_discord_role, remove_role};

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "booster-roles",
    desc = "Let server boosters create their own role."
)]
pub enum BoosterRolesCommand {
    #[command(name = "enable")]
    Enable(EnableBoosterRoles),
    #[command(name = "disable")]
    Disable(DisableBoosterRoles),
    #[command(name = "reset")]
    Reset(ResetBoosterRole),
    #[command(name = "grant")]
    Grant(GrantBoosterRole),
    #[command(name = "revoke")]
    Revoke(RevokeBoosterRole),
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "enable", desc = "Let boosters create a custom role.")]
pub struct EnableBoosterRoles {
    /// Place custom roles directly above this role
    anchor: Option<Id<RoleMarker>>,
}

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "disable",
    desc = "Stop custom roles and delete the existing ones."
)]
pub struct DisableBoosterRoles;

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "reset",
    desc = "Delete a member's custom role and saved style."
)]
pub struct ResetBoosterRole {
    /// Member whose custom role to delete
    member: Id<UserMarker>,
}

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "grant",
    desc = "Let a member have a custom role without boosting."
)]
pub struct GrantBoosterRole {
    /// Member to give access to
    member: Id<UserMarker>,
}

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "revoke",
    desc = "Take back a member's access so they need to boost again."
)]
pub struct RevokeBoosterRole {
    /// Member to take access from
    member: Id<UserMarker>,
}

pub async fn run(ctx: &CommandContext, command: BoosterRolesCommand) -> Result<(), Error> {
    let guild_id = ctx.guild_id().expect("guild-only command has a guild ID");
    let settings = GuildSettingsRepository::new(&ctx.state.database);
    let roles = BoosterRoleRepository::new(&ctx.state.database);

    match command {
        BoosterRolesCommand::Enable(EnableBoosterRoles { anchor }) => {
            if anchor.is_some_and(|anchor| !below_bot(&ctx.state, guild_id, anchor)) {
                return ctx
                    .send(
                        Embed::new(EmbedKind::Error, "Anchor Role Too High").description(
                            "Pick a role below Yin's highest role so Yin can place custom roles above it.",
                        ),
                    )
                    .await;
            }

            settings
                .set_booster_roles(guild_id.get(), true, anchor.map(Id::get))
                .await?;

            ctx.send(
                Embed::new(EmbedKind::Success, "Booster Roles Enabled")
                    .description("Boosters can now create a custom role with `/booster-role`."),
            )
            .await
        }

        BoosterRolesCommand::Disable(_) => {
            ctx.defer().await?;

            let anchor = settings
                .find_by_guild_id(guild_id.get())
                .await?
                .and_then(|settings| settings.booster_role_anchor_id);

            settings
                .set_booster_roles(guild_id.get(), false, anchor)
                .await?;

            let mut removed = 0;
            for role in roles.list(guild_id.get()).await? {
                if role.role_id.is_some() {
                    remove_role(&ctx.state, &role).await?;
                    removed += 1;
                }
            }

            ctx.send(
                Embed::new(EmbedKind::Success, "Booster Roles Disabled").description(format!(
                    "Deleted {removed} custom role(s). Re-enabling will recreate members roles."
                )),
            )
            .await
        }

        BoosterRolesCommand::Reset(ResetBoosterRole { member }) => {
            ctx.defer().await?;

            let Some(role) = roles.find(guild_id.get(), member.get()).await? else {
                return ctx
                    .send(
                        Embed::new(EmbedKind::Error, "No Custom Role")
                            .description(format!("<@{member}> hasn't set up a custom role.")),
                    )
                    .await;
            };

            delete_discord_role(&ctx.state, &role).await?;
            roles.delete(guild_id.get(), member.get()).await?;

            ctx.send(
                Embed::new(EmbedKind::Success, "Custom Role Reset").description(format!(
                    "Deleted <@{member}>'s custom role and saved style."
                )),
            )
            .await
        }

        BoosterRolesCommand::Grant(GrantBoosterRole { member }) => {
            roles.grant(guild_id.get(), member.get()).await?;

            ctx.send(
                Embed::new(EmbedKind::Success, "Access Granted").description(format!(
                    "<@{member}> can have a custom role without boosting."
                )),
            )
            .await
        }

        BoosterRolesCommand::Revoke(RevokeBoosterRole { member }) => {
            if !roles.revoke(guild_id.get(), member.get()).await? {
                return ctx
                    .send(
                        Embed::new(EmbedKind::Error, "No Access Granted")
                            .description(format!("<@{member}> wasn't granted access.")),
                    )
                    .await;
            }

            ctx.send(
                Embed::new(EmbedKind::Success, "Access Revoked")
                    .description(format!("<@{member}> needs to boost to keep a custom role.")),
            )
            .await
        }
    }
}

// assumes the anchor is fine when not in cache.discord rejects bad placements anyway
fn below_bot(state: &BotState, guild_id: Id<GuildMarker>, anchor: Id<RoleMarker>) -> bool {
    let anchor_position = state.cache.role(anchor).map(|role| role.position);
    match (anchor_position, bot_top_position(state, guild_id)) {
        (Some(anchor), Some(bot)) => anchor < bot,
        _ => true,
    }
}
