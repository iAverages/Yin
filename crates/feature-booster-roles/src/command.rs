use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bot_core::Error;
use bot_core::cdn::emoji_url;
use bot_core::command::{CommandContext, CommandFuture};
use bot_core::response::{Embed, EmbedKind};
use database::settings::{BoosterRoleName, RoleColor};
use database::{BoosterRole, BoosterRoleRepository, BoosterRoleStyle, GuildSettingsRepository};
use twilight_interactions::command::{CommandModel, CreateCommand};
use twilight_model::channel::Attachment;
use twilight_model::id::Id;
use twilight_model::id::marker::{EmojiMarker, RoleMarker};

use crate::sync::{GuildFeatures, sync_role};
use crate::{api_error_code, delete_discord_role, sync_lock};

const MAX_ICON_BYTES: u64 = 256 * 1024;

#[derive(CommandModel, CreateCommand)]
#[command(
    name = "booster-role",
    desc = "Create and style your own role as a server booster."
)]
pub enum BoosterRoleCommand {
    #[command(name = "set")]
    Set(Box<SetRole>),
    #[command(name = "view")]
    View(ViewRole),
    #[command(name = "remove")]
    Remove(RemoveRole),
}

#[derive(CommandModel, CreateCommand, Default)]
#[command(
    name = "set",
    desc = "Create or edit your role. Options you leave out stay the same."
)]
pub struct SetRole {
    /// Role name, needed for a new role
    pub(crate) name: Option<String>,
    /// Main color as hex like #ff00aa, needed for a new role
    pub(crate) color: Option<String>,
    /// Second color for a gradient like #00aaff, or none to remove it
    pub(crate) gradient_color: Option<String>,
    /// Use Discord's holographic style instead of the colors
    pub(crate) holographic: Option<bool>,
    /// A standard or custom emoji as the icon
    pub(crate) emoji: Option<String>,
    /// A PNG or JPEG image up to 256 KB as the icon
    pub(crate) image: Option<Attachment>,
    /// Remove the icon
    pub(crate) remove_icon: Option<bool>,
}

pub(crate) struct RoleEdit<'a> {
    name: Option<BoosterRoleName>,
    color: Option<RoleColor>,
    gradient_color: Option<Option<RoleColor>>,
    holographic: Option<bool>,
    icon: Option<IconEdit<'a>>,
}

enum IconEdit<'a> {
    Emoji(&'a str),
    CustomEmoji(Id<EmojiMarker>),
    Image(&'a Attachment),
    Remove,
}

#[derive(CommandModel, CreateCommand)]
#[command(name = "view", desc = "View your custom role.")]
pub struct ViewRole;

#[derive(CommandModel, CreateCommand)]
#[command(name = "remove", desc = "Delete your custom role and saved style.")]
pub struct RemoveRole;

pub fn run(ctx: &CommandContext) -> CommandFuture<'_> {
    Box::pin(async move {
        match ctx.parse::<BoosterRoleCommand>()? {
            BoosterRoleCommand::Set(command) => set(ctx, *command).await,
            BoosterRoleCommand::View(_) => view(ctx).await,
            BoosterRoleCommand::Remove(_) => remove(ctx).await,
        }
    })
}

async fn set(ctx: &CommandContext, command: SetRole) -> Result<(), Error> {
    let edit = match parse_edit(&command) {
        Ok(edit) => edit,
        Err(reason) => return ctx.send(error("Invalid Role", reason)).await,
    };

    ctx.defer().await?;

    let anchor_id = match eligibility(ctx).await? {
        Ok(anchor_id) => anchor_id,
        Err(reason) => return ctx.send(error("Not Available", reason)).await,
    };

    let (guild_id, user_id) = ids(ctx);
    save(ctx, guild_id, user_id, edit, anchor_id).await
}

async fn view(ctx: &CommandContext) -> Result<(), Error> {
    let (guild_id, user_id) = ids(ctx);
    let Some(role) = BoosterRoleRepository::new(&ctx.state.database)
        .find(guild_id, user_id)
        .await?
    else {
        return ctx
            .send(error(
                "No Custom Role",
                "Create one with `/booster-role set`.",
            ))
            .await;
    };

    let mut embed = Embed::new(EmbedKind::Info, role.name.as_str()).field(
        "Color",
        hex(role.primary_color),
        true,
    );

    if role.holographic {
        embed = embed.field("Style", "Holographic", true);
    } else if let Some(color) = role.secondary_color {
        embed = embed.field("Gradient", hex(color), true);
    }

    if let Some(emoji) = &role.unicode_emoji {
        embed = embed.field("Icon", emoji.as_str(), true);
    } else if role.icon.is_some() {
        embed = embed.field("Icon", "Custom image", true);
    }

    let status = match role.role_id {
        Some(role_id) => format!("<@&{role_id}>"),
        None => "Not active. It comes back when you boost again.".to_owned(),
    };

    ctx.send(embed.field("Role", status, false)).await
}

async fn remove(ctx: &CommandContext) -> Result<(), Error> {
    ctx.defer().await?;

    let (guild_id, user_id) = ids(ctx);
    let repository = BoosterRoleRepository::new(&ctx.state.database);
    let _lock = sync_lock().await;

    let Some(role) = repository.find(guild_id, user_id).await? else {
        return ctx
            .send(error(
                "No Custom Role",
                "You don't have a custom role to remove.",
            ))
            .await;
    };

    delete_discord_role(&ctx.state, &role).await?;
    repository.delete(guild_id, user_id).await?;

    ctx.send(
        Embed::new(EmbedKind::Success, "Custom Role Removed")
            .description("Your role and saved style were deleted."),
    )
    .await
}

/// Applies `set` options to a member's role, creating it if needed.
pub(crate) async fn save(
    ctx: &CommandContext,
    guild_id: u64,
    user_id: u64,
    edit: RoleEdit<'_>,
    anchor_id: Option<u64>,
) -> Result<(), Error> {
    let image = match edit.icon {
        Some(IconEdit::Image(image)) => match icon_data_uri(image).await? {
            Some(icon) => Some(icon),
            None => {
                return ctx
                    .send(error(
                        "Invalid Image",
                        "Images must be PNG or JPEG and at most 256 KB.",
                    ))
                    .await;
            }
        },
        Some(IconEdit::CustomEmoji(emoji_id)) => {
            match download_data_uri(&emoji_url(emoji_id), "image/png").await {
                Ok(icon) => Some(icon),
                Err(failure) if is_not_found(&failure) => {
                    return ctx
                        .send(error("Unknown Emoji", "That custom emoji doesn't exist."))
                        .await;
                }
                Err(failure) => return Err(failure),
            }
        }
        _ => None,
    };

    let repository = BoosterRoleRepository::new(&ctx.state.database);
    let _lock = sync_lock().await;
    let existing = repository.find(guild_id, user_id).await?;

    let Some(style) = merged_style(existing.as_ref(), &edit) else {
        return ctx
            .send(error(
                "Name and Color Needed",
                "Pick a `name` and `color` to create the role.",
            ))
            .await;
    };

    let mut role = existing.unwrap_or_else(|| BoosterRole {
        guild_id,
        user_id,
        role_id: None,
        name: String::new(),
        primary_color: 0,
        secondary_color: None,
        holographic: false,
        icon: None,
        unicode_emoji: None,
    });

    role.name = style.name.as_str().to_owned();
    role.primary_color = style.primary_color.get();
    role.secondary_color = style.secondary_color.map(RoleColor::get);
    role.holographic = style.holographic;

    if let Some(icon) = &edit.icon {
        role.icon = image;
        role.unicode_emoji = match icon {
            IconEdit::Emoji(emoji) => Some((*emoji).to_owned()),
            _ => None,
        };
    }

    let Some(role_id) = sync(ctx, &role, anchor_id).await? else {
        return Ok(());
    };

    repository.upsert_style(guild_id, user_id, &style).await?;

    if edit.icon.is_some() {
        repository
            .set_icon(
                guild_id,
                user_id,
                role.icon.as_deref(),
                role.unicode_emoji.as_deref(),
            )
            .await?;
    }

    repository
        .set_role_id(guild_id, user_id, Some(role_id.get()))
        .await?;

    ctx.send(saved(ctx, &role, role_id)).await
}

pub(crate) fn parse_edit(options: &SetRole) -> Result<RoleEdit<'_>, &'static str> {
    let name = options
        .name
        .as_deref()
        .map(|name| BoosterRoleName::parse(name).ok_or("Names must be 1-100 characters."))
        .transpose()?;

    let color = options.color.as_deref().map(parse_color).transpose()?;

    let gradient_color = match options.gradient_color.as_deref().map(str::trim) {
        Some(value) if value.eq_ignore_ascii_case("none") => Some(None),
        Some(value) => Some(Some(parse_color(value)?)),
        None => None,
    };

    let emoji = options
        .emoji
        .as_deref()
        .map(str::trim)
        .filter(|emoji| !emoji.is_empty());

    let icon = match (emoji, &options.image, options.remove_icon == Some(true)) {
        (None, None, false) => None,
        (Some(emoji), None, false) => Some(parse_emoji(emoji)?),
        (None, Some(image), false) => Some(IconEdit::Image(image)),
        (None, None, true) => Some(IconEdit::Remove),
        _ => return Err("Pick only one of `emoji`, `image` or `remove_icon`."),
    };

    if name.is_none()
        && color.is_none()
        && gradient_color.is_none()
        && options.holographic.is_none()
        && icon.is_none()
    {
        return Err("Pick at least one option to change.");
    }

    Ok(RoleEdit {
        name,
        color,
        gradient_color,
        holographic: options.holographic,
        icon,
    })
}

fn parse_emoji(emoji: &str) -> Result<IconEdit<'_>, &'static str> {
    // custom emojis arrive as <:name:id>, or <a:name:id> when animated
    let custom = emoji
        .strip_prefix('<')
        .and_then(|emoji| emoji.strip_suffix('>'));

    if let Some(custom) = custom {
        return custom
            .rsplit_once(':')
            .and_then(|(_, id)| id.parse().ok())
            .map(IconEdit::CustomEmoji)
            .ok_or("That isn't an emoji.");
    }

    if emoji.chars().count() > 32 {
        return Err("That isn't an emoji.");
    }

    Ok(IconEdit::Emoji(emoji))
}

fn parse_color(value: &str) -> Result<RoleColor, &'static str> {
    RoleColor::parse(value).ok_or("Colors must be six hex digits like `#ff00aa`.")
}

fn merged_style(role: Option<&BoosterRole>, edit: &RoleEdit) -> Option<BoosterRoleStyle> {
    let name = match &edit.name {
        Some(name) => name.clone(),
        None => BoosterRoleName::parse(&role?.name)?,
    };

    let primary_color = match edit.color {
        Some(color) => color,
        None => RoleColor::new(role?.primary_color)?,
    };

    let secondary_color = edit.gradient_color.unwrap_or_else(|| {
        role.and_then(|role| role.secondary_color)
            .and_then(RoleColor::new)
    });

    let holographic = edit
        .holographic
        .unwrap_or_else(|| role.is_some_and(|role| role.holographic));

    Some(BoosterRoleStyle {
        name,
        primary_color,
        secondary_color,
        holographic,
    })
}

async fn eligibility(ctx: &CommandContext) -> Result<Result<Option<u64>, &'static str>, Error> {
    let (guild_id, user_id) = ids(ctx);
    let settings = GuildSettingsRepository::new(&ctx.state.database)
        .find_by_guild_id(guild_id)
        .await?
        .filter(|settings| settings.booster_roles_enabled);

    let Some(settings) = settings else {
        return Ok(Err("Custom booster roles aren't enabled in this server."));
    };

    let boosting = ctx
        .interaction
        .member
        .as_ref()
        .is_some_and(|member| member.premium_since.is_some());

    if !boosting
        && !BoosterRoleRepository::new(&ctx.state.database)
            .is_granted(guild_id, user_id)
            .await?
    {
        return Ok(Err("Only server boosters can have a custom role."));
    }

    Ok(Ok(settings.booster_role_anchor_id))
}

async fn sync(
    ctx: &CommandContext,
    role: &BoosterRole,
    anchor_id: Option<u64>,
) -> Result<Option<Id<RoleMarker>>, Error> {
    let failure = match sync_role(&ctx.state, role, anchor_id).await {
        Ok(role_id) => return Ok(Some(role_id)),
        Err(failure) => failure,
    };

    let code = failure
        .downcast_ref::<twilight_http::Error>()
        .and_then(|failure| api_error_code(failure.kind()));

    let reason = match code {
        Some(10007) => "That member isn't in this server.",
        Some(50013) => {
            "Yin can't manage this role. It needs Manage Roles, and its highest role must be above the custom roles."
        }
        Some(50035) => {
            "Discord rejected this style. Check the emoji is a standard or custom emoji and the image is a valid PNG or JPEG."
        }
        Some(30005) => "This server has reached Discord's 250 role limit.",
        _ => return Err(failure),
    };

    ctx.send(error("Couldn't Update the Role", reason)).await?;

    Ok(None)
}

async fn icon_data_uri(image: &Attachment) -> Result<Option<String>, Error> {
    let mime = image
        .content_type
        .as_deref()
        .and_then(|content_type| content_type.split(';').next());

    let Some(mime @ ("image/png" | "image/jpeg")) = mime else {
        return Ok(None);
    };

    if image.size > MAX_ICON_BYTES {
        return Ok(None);
    }

    download_data_uri(&image.url, mime).await.map(Some)
}

pub(crate) async fn download_data_uri(url: &str, mime: &str) -> Result<String, Error> {
    let bytes = reqwest::get(url).await?.error_for_status()?.bytes().await?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
}

fn is_not_found(error: &Error) -> bool {
    error
        .downcast_ref::<reqwest::Error>()
        .and_then(reqwest::Error::status)
        == Some(reqwest::StatusCode::NOT_FOUND)
}

fn saved(ctx: &CommandContext, role: &BoosterRole, role_id: Id<RoleMarker>) -> Embed {
    let features = GuildFeatures::cached(&ctx.state, Id::new(role.guild_id));
    let mut description = format!("<@&{role_id}> is ready.");

    if (role.secondary_color.is_some() || role.holographic) && !features.enhanced_colors {
        description.push_str(
            "\n\nThis server can't show gradient or holographic roles yet, so the role uses its main color for now.",
        );
    }

    if (role.icon.is_some() || role.unicode_emoji.is_some()) && !features.role_icons {
        description
            .push_str("\n\nThis server can't show role icons yet, so the icon is saved for later.");
    }

    Embed::new(EmbedKind::Success, "Custom Role Saved").description(description)
}

fn ids(ctx: &CommandContext) -> (u64, u64) {
    let guild_id = ctx.guild_id().expect("guild-only command has a guild ID");
    (guild_id.get(), ctx.author().id.get())
}

pub(crate) fn error(title: &str, description: &str) -> Embed {
    Embed::new(EmbedKind::Error, title).description(description)
}

fn hex(color: u32) -> String {
    format!("`#{color:06x}`")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_role() -> BoosterRole {
        BoosterRole {
            guild_id: 10,
            user_id: 1,
            role_id: Some(500),
            name: "Star".to_owned(),
            primary_color: 0xff00aa,
            secondary_color: Some(0x00aaff),
            holographic: false,
            icon: None,
            unicode_emoji: Some("⭐".to_owned()),
        }
    }

    #[test]
    fn a_new_role_needs_a_name_and_color() {
        let color_only = SetRole {
            color: Some("#ff00aa".to_owned()),
            ..Default::default()
        };
        assert!(merged_style(None, &parse_edit(&color_only).unwrap()).is_none());

        let both = SetRole {
            name: Some(" Star ".to_owned()),
            ..color_only
        };
        let style = merged_style(None, &parse_edit(&both).unwrap()).unwrap();
        assert_eq!(style.name.as_str(), "Star");
        assert_eq!(style.primary_color.get(), 0xff00aa);
    }

    #[test]
    fn left_out_options_keep_the_saved_style() {
        let options = SetRole {
            name: Some("Comet".to_owned()),
            ..Default::default()
        };
        let style = merged_style(Some(&saved_role()), &parse_edit(&options).unwrap()).unwrap();
        assert_eq!(style.name.as_str(), "Comet");
        assert_eq!(style.primary_color.get(), 0xff00aa);
        assert_eq!(style.secondary_color.map(RoleColor::get), Some(0x00aaff));
    }

    #[test]
    fn a_gradient_of_none_removes_it() {
        let options = SetRole {
            gradient_color: Some("None".to_owned()),
            ..Default::default()
        };
        let style = merged_style(Some(&saved_role()), &parse_edit(&options).unwrap()).unwrap();
        assert_eq!(style.secondary_color, None);
    }

    #[test]
    fn invalid_colors_are_rejected() {
        let options = SetRole {
            gradient_color: Some("blue".to_owned()),
            ..Default::default()
        };
        assert!(parse_edit(&options).is_err());
    }

    #[test]
    fn icons_take_one_of_emoji_image_or_remove() {
        let emoji = SetRole {
            emoji: Some(" ⭐ ".to_owned()),
            ..Default::default()
        };
        assert!(matches!(
            parse_edit(&emoji).unwrap().icon,
            Some(IconEdit::Emoji("⭐"))
        ));

        let both = SetRole {
            remove_icon: Some(true),
            ..emoji
        };
        assert!(parse_edit(&both).is_err());
    }

    #[test]
    fn custom_emojis_are_read_by_id() {
        for emoji in ["<:meow:123>", "<a:meow:123>"] {
            assert!(matches!(
                parse_emoji(emoji),
                Ok(IconEdit::CustomEmoji(id)) if id.get() == 123
            ));
        }

        for emoji in ["<:meow:>", "<:meow:0>", "<meow>", "<@123>"] {
            assert!(parse_emoji(emoji).is_err());
        }
    }

    #[test]
    fn set_needs_at_least_one_option() {
        let options = SetRole {
            remove_icon: Some(false),
            ..Default::default()
        };
        assert!(parse_edit(&options).is_err());
    }
}
