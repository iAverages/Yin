use bot_core::cdn::role_icon_url;
use bot_core::command::CommandContext;
use bot_core::response::{Embed, EmbedKind};
use bot_core::{BotState, Error};
use database::settings::{BoosterRoleName, RoleColor};
use database::{BoosterRoleRepository, BoosterRoleStyle, GuildSettingsRepository};
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::channel::Attachment;
use twilight_model::guild::Role;
use twilight_model::id::Id;
use twilight_model::id::marker::{GuildMarker, RoleMarker, UserMarker};

use crate::command::{SetRole, download_data_uri, error, parse_edit, save};
use crate::lifecycle::{reconcile, refresh};
use crate::registration::{register_command, unregister_command};
use crate::{bot_top_position, delete_discord_role, remove_role, sync_lock};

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
    #[command(name = "set")]
    Set(Box<AdminSetRole>),
    #[command(name = "bind")]
    Bind(BindBoosterRole),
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

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "set",
    desc = "Create or edit a member's custom role. Also grants them access."
)]
pub struct AdminSetRole {
    /// Member whose role to set
    member: Id<UserMarker>,
    /// Role name, needed for a new role
    name: Option<String>,
    /// Main color as hex like #ff00aa, needed for a new role
    color: Option<String>,
    /// Second color for a gradient like #00aaff, or none to remove it
    gradient_color: Option<String>,
    /// Use Discord's holographic style instead of the colors
    holographic: Option<bool>,
    /// A standard or custom emoji as the icon
    emoji: Option<String>,
    /// A PNG or JPEG image up to 256 KB as the icon
    image: Option<Attachment>,
    /// Remove the icon
    remove_icon: Option<bool>,
}

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "bind",
    desc = "Make an existing role a member's custom role. Also grants them access."
)]
pub struct BindBoosterRole {
    /// Member who should own the role
    member: Id<UserMarker>,
    /// Existing role to take over
    role: Id<RoleMarker>,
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

            ctx.defer().await?;

            settings
                .set_booster_roles(guild_id.get(), true, anchor.map(Id::get))
                .await?;

            register_command(&ctx.state, guild_id).await?;
            reconcile(&ctx.state, guild_id).await?;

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

            unregister_command(&ctx.state, guild_id).await?;

            let mut removed = 0;
            let _lock = sync_lock().await;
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

            let _lock = sync_lock().await;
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
            ctx.defer().await?;

            roles.grant(guild_id.get(), member.get()).await?;
            refresh(&ctx.state, guild_id, member).await?;

            ctx.send(
                Embed::new(EmbedKind::Success, "Access Granted").description(format!(
                    "<@{member}> can have a custom role without boosting."
                )),
            )
            .await
        }

        BoosterRolesCommand::Revoke(RevokeBoosterRole { member }) => {
            ctx.defer().await?;

            if !roles.revoke(guild_id.get(), member.get()).await? {
                return ctx
                    .send(
                        Embed::new(EmbedKind::Error, "No Access Granted")
                            .description(format!("<@{member}> wasn't granted access.")),
                    )
                    .await;
            }

            refresh(&ctx.state, guild_id, member).await?;

            ctx.send(
                Embed::new(EmbedKind::Success, "Access Revoked")
                    .description(format!("<@{member}> needs to boost to keep a custom role.")),
            )
            .await
        }

        BoosterRolesCommand::Set(command) => set(ctx, guild_id.get(), *command).await,

        BoosterRolesCommand::Bind(command) => bind(ctx, guild_id, command).await,
    }
}

async fn set(ctx: &CommandContext, guild_id: u64, command: AdminSetRole) -> Result<(), Error> {
    let member = command.member.get();
    let options = SetRole {
        name: command.name,
        color: command.color,
        gradient_color: command.gradient_color,
        holographic: command.holographic,
        emoji: command.emoji,
        image: command.image,
        remove_icon: command.remove_icon,
    };
    let edit = match parse_edit(&options) {
        Ok(edit) => edit,
        Err(reason) => return ctx.send(error("Invalid Role", reason)).await,
    };

    ctx.defer().await?;

    let Some(anchor_id) = require_enabled(ctx, guild_id).await? else {
        return Ok(());
    };

    BoosterRoleRepository::new(&ctx.state.database)
        .grant(guild_id, member)
        .await?;

    save(ctx, guild_id, member, edit, anchor_id).await
}

async fn bind(
    ctx: &CommandContext,
    guild_id: Id<GuildMarker>,
    command: BindBoosterRole,
) -> Result<(), Error> {
    let BindBoosterRole {
        member,
        role: role_id,
    } = command;

    ctx.defer().await?;

    if require_enabled(ctx, guild_id.get()).await?.is_none() {
        return Ok(());
    }

    let Some(role) = ctx
        .state
        .cache
        .role(role_id)
        .map(|role| role.resource().clone())
    else {
        return ctx
            .send(error(
                "Unknown Role",
                "Yin can't see that role yet. Try again in a moment.",
            ))
            .await;
    };

    if role.id.get() == guild_id.get() || role.managed {
        return ctx
            .send(error(
                "Can't Bind That Role",
                "Pick a normal role, not @everyone or a role managed by Discord or another app.",
            ))
            .await;
    }

    if !below_bot(&ctx.state, guild_id, role_id) {
        return ctx
            .send(error(
                "Role Too High",
                "Pick a role below Yin's highest role so Yin can manage it.",
            ))
            .await;
    }

    let roles = BoosterRoleRepository::new(&ctx.state.database);
    let _lock = sync_lock().await;

    if let Some(owner) = roles.find_by_role(guild_id.get(), role_id.get()).await?
        && owner.user_id != member.get()
    {
        return ctx
            .send(error(
                "Already Bound",
                &format!(
                    "<@&{role_id}> is already <@{}>'s custom role.",
                    owner.user_id
                ),
            ))
            .await;
    }

    if let Some(existing) = roles.find(guild_id.get(), member.get()).await?
        && existing.role_id.is_some_and(|id| id != role_id.get())
    {
        return ctx
            .send(error(
                "Already Has a Role",
                &format!("<@{member}> already has a custom role. Use `reset` first."),
            ))
            .await;
    }

    let Some(style) = bound_style(&role) else {
        return ctx
            .send(error(
                "Can't Bind That Role",
                "That role's name can't be used as a custom role name.",
            ))
            .await;
    };

    let icon = match &role.icon {
        Some(hash) => Some(download_data_uri(&role_icon_url(role.id, hash), "image/png").await?),
        None => None,
    };

    ctx.state
        .http
        .add_guild_member_role(guild_id, member, role_id)
        .await?;

    roles
        .upsert_style(guild_id.get(), member.get(), &style)
        .await?;
    roles
        .set_icon(
            guild_id.get(),
            member.get(),
            icon.as_deref(),
            role.unicode_emoji.as_deref(),
        )
        .await?;
    roles
        .set_role_id(guild_id.get(), member.get(), Some(role_id.get()))
        .await?;
    roles.grant(guild_id.get(), member.get()).await?;

    ctx.send(
        Embed::new(EmbedKind::Success, "Role Bound")
            .description(format!("<@&{role_id}> is now <@{member}>'s custom role.")),
    )
    .await
}

/// The anchor role when booster roles are on, or `None` after telling the admin they're off.
async fn require_enabled(
    ctx: &CommandContext,
    guild_id: u64,
) -> Result<Option<Option<u64>>, Error> {
    let settings = GuildSettingsRepository::new(&ctx.state.database)
        .find_by_guild_id(guild_id)
        .await?
        .filter(|settings| settings.booster_roles_enabled);

    if settings.is_none() {
        ctx.send(error(
            "Booster Roles Are Off",
            "Turn them on with `/guild booster-roles enable` first.",
        ))
        .await?;
    }

    Ok(settings.map(|settings| settings.booster_role_anchor_id))
}

fn bound_style(role: &Role) -> Option<BoosterRoleStyle> {
    let holographic = role.colors.tertiary_color.is_some();
    let secondary_color = match role.colors.secondary_color.filter(|_| !holographic) {
        Some(color) => Some(RoleColor::new(color)?),
        None => None,
    };

    Some(BoosterRoleStyle {
        name: BoosterRoleName::parse(&role.name)?,
        primary_color: RoleColor::new(role.colors.primary_color)?,
        secondary_color,
        holographic,
    })
}

// assumes the anchor is fine when not in cache.discord rejects bad placements anyway
fn below_bot(state: &BotState, guild_id: Id<GuildMarker>, anchor: Id<RoleMarker>) -> bool {
    let anchor_position = state.cache.role(anchor).map(|role| role.position);
    match (anchor_position, bot_top_position(state, guild_id)) {
        (Some(anchor), Some(bot)) => anchor < bot,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(name: &str, secondary: Option<u32>, tertiary: Option<u32>) -> Role {
        serde_json::from_value(serde_json::json!({
            "id": "2",
            "name": name,
            "color": 0xff00aa,
            "colors": {
                "primary_color": 0xff00aa,
                "secondary_color": secondary,
                "tertiary_color": tertiary,
            },
            "hoist": false,
            "position": 1,
            "permissions": "0",
            "managed": false,
            "mentionable": false,
            "flags": 0,
        }))
        .unwrap()
    }

    #[test]
    fn bound_roles_keep_their_gradient() {
        let style = bound_style(&role("Star", Some(0x00aaff), None)).unwrap();
        assert_eq!(style.name.as_str(), "Star");
        assert_eq!(style.primary_color.get(), 0xff00aa);
        assert_eq!(style.secondary_color.map(RoleColor::get), Some(0x00aaff));
        assert!(!style.holographic);
    }

    #[test]
    fn bound_holographic_roles_drop_the_preset_colors() {
        let style = bound_style(&role("Star", Some(16759788), Some(16761760))).unwrap();
        assert!(style.holographic);
        assert_eq!(style.secondary_color, None);
    }

    #[test]
    fn bound_roles_need_a_usable_name() {
        assert!(bound_style(&role("   ", None, None)).is_none());
    }
}
