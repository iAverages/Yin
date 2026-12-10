use bot_core::{BotState, Error};
use database::BoosterRole;
use twilight_model::guild::{GuildFeature, Permissions, RoleColors, RolePosition};
use twilight_model::id::Id;
use twilight_model::id::marker::{GuildMarker, RoleMarker};

use crate::{bot_top_position, is_unknown_role};

// discord forces these values whenever a role sends a tertiary color
const HOLOGRAPHIC: RoleColors = RoleColors {
    primary_color: 11127295,
    secondary_color: Some(16759788),
    tertiary_color: Some(16761760),
};

pub async fn sync_role(
    state: &BotState,
    role: &BoosterRole,
    anchor_id: Option<u64>,
) -> Result<Id<RoleMarker>, Error> {
    let guild_id = Id::new(role.guild_id);
    let features = GuildFeatures::cached(state, guild_id);
    let colors = role_colors(role, features.enhanced_colors);

    let updated = match role.role_id {
        Some(role_id) => update_role(state, role, Id::new(role_id), &colors, features).await?,
        None => None,
    };

    let role_id = match updated {
        Some(role_id) => role_id,
        None => create_role(state, role, &colors, features).await?,
    };

    if let Some(position) = target_position(state, guild_id, anchor_id) {
        state
            .http
            .update_role_positions(
                guild_id,
                &[RolePosition {
                    id: role_id,
                    position,
                }],
            )
            .await?;
    }

    state
        .http
        .add_guild_member_role(guild_id, Id::new(role.user_id), role_id)
        .await?;
    Ok(role_id)
}

async fn update_role(
    state: &BotState,
    role: &BoosterRole,
    role_id: Id<RoleMarker>,
    colors: &RoleColors,
    features: GuildFeatures,
) -> Result<Option<Id<RoleMarker>>, Error> {
    let mut request = state
        .http
        .update_role(Id::new(role.guild_id), role_id)
        .name(Some(&role.name))
        .colors(Some(colors.clone()));

    if features.role_icons {
        request = request
            .icon(role.icon.as_deref())
            .unicode_emoji(role.unicode_emoji.as_deref());
    }

    match request.await {
        Ok(_) => Ok(Some(role_id)),
        Err(error) if is_unknown_role(error.kind()) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

async fn create_role(
    state: &BotState,
    role: &BoosterRole,
    colors: &RoleColors,
    features: GuildFeatures,
) -> Result<Id<RoleMarker>, Error> {
    let mut request = state
        .http
        .create_role(Id::new(role.guild_id))
        .name(&role.name)
        .colors(colors.clone())
        // Leaving permissions out copies the @everyone permissions.
        .permissions(Permissions::empty());

    if features.role_icons {
        if let Some(icon) = &role.icon {
            request = request.icon(icon);
        }
        if let Some(emoji) = &role.unicode_emoji {
            request = request.unicode_emoji(emoji);
        }
    }

    Ok(request.await?.model().await?.id)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct GuildFeatures {
    pub enhanced_colors: bool,
    pub role_icons: bool,
}

impl GuildFeatures {
    pub fn cached(state: &BotState, guild_id: Id<GuildMarker>) -> Self {
        let Some(guild) = state.cache.guild(guild_id) else {
            return Self::default();
        };
        Self {
            enhanced_colors: guild
                .features()
                .any(|feature| *feature == GuildFeature::EnhancedRoleColors),
            role_icons: guild
                .features()
                .any(|feature| *feature == GuildFeature::RoleIcons),
        }
    }
}

fn role_colors(role: &BoosterRole, enhanced: bool) -> RoleColors {
    if enhanced && role.holographic {
        return HOLOGRAPHIC;
    }

    RoleColors {
        primary_color: role.primary_color,
        secondary_color: role.secondary_color.filter(|_| enhanced),
        tertiary_color: None,
    }
}

fn target_position(
    state: &BotState,
    guild_id: Id<GuildMarker>,
    anchor_id: Option<u64>,
) -> Option<u64> {
    let anchor = match anchor_id {
        Some(anchor_id) => state.cache.role(Id::new(anchor_id))?.position,
        None => {
            state
                .cache
                .guild_roles(guild_id)?
                .iter()
                .filter_map(|role_id| state.cache.role(*role_id))
                .find(|role| {
                    role.tags
                        .as_ref()
                        .is_some_and(|tags| tags.premium_subscriber)
                })?
                .position
        }
    };

    let target = anchor + 1;

    if bot_top_position(state, guild_id).is_some_and(|bot| target >= bot) {
        tracing::warn!(
            guild_id = guild_id.get(),
            "booster role anchor is not below the bot's highest role"
        );
        return None;
    }

    u64::try_from(target).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(secondary_color: Option<u32>, holographic: bool) -> BoosterRole {
        BoosterRole {
            guild_id: 1,
            user_id: 2,
            role_id: None,
            name: "Star".to_owned(),
            primary_color: 0xff00aa,
            secondary_color,
            holographic,
            icon: None,
            unicode_emoji: None,
        }
    }

    fn solid(primary_color: u32) -> RoleColors {
        RoleColors {
            primary_color,
            secondary_color: None,
            tertiary_color: None,
        }
    }

    #[test]
    fn servers_without_enhanced_colors_get_the_main_color() {
        assert_eq!(
            role_colors(&role(Some(0x00aaff), false), false),
            solid(0xff00aa)
        );
        assert_eq!(
            role_colors(&role(Some(0x00aaff), true), false),
            solid(0xff00aa)
        );
    }

    #[test]
    fn gradients_send_both_colors() {
        assert_eq!(
            role_colors(&role(Some(0x00aaff), false), true),
            RoleColors {
                primary_color: 0xff00aa,
                secondary_color: Some(0x00aaff),
                tertiary_color: None,
            }
        );
    }

    #[test]
    fn holographic_uses_discords_preset() {
        assert_eq!(role_colors(&role(Some(0x00aaff), true), true), HOLOGRAPHIC);
    }
}
