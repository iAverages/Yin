use std::cmp::Reverse;

use bot_core::{BotState, Error};
use database::BoosterRole;
use twilight_model::guild::{GuildFeature, Permissions, RoleColors, RolePosition};
use twilight_model::id::Id;
use twilight_model::id::marker::{GuildMarker, RoleMarker};

use crate::is_unknown_role;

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

    // the role id isn't saved yet, so failing here would leave an untracked role behind
    if let Err(error) = place_role(state, guild_id, role_id, anchor_id.map(Id::new)).await {
        tracing::error!(guild_id = guild_id.get(), %error, "failed to place booster role");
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

async fn place_role(
    state: &BotState,
    guild_id: Id<GuildMarker>,
    role_id: Id<RoleMarker>,
    anchor_id: Option<Id<RoleMarker>>,
) -> Result<(), Error> {
    let roles = state.http.roles(guild_id).await?.models().await?;

    let anchor_id = anchor_id.or_else(|| {
        roles
            .iter()
            .find(|role| {
                role.tags
                    .as_ref()
                    .is_some_and(|tags| tags.premium_subscriber)
            })
            .map(|role| role.id)
    });

    let positions = roles.iter().map(|role| (role.id, role.position)).collect();
    let moves = anchor_id.and_then(|anchor_id| moves_above(positions, role_id, anchor_id));

    let Some(moves) = moves else {
        tracing::warn!(guild_id = guild_id.get(), "booster role anchor not found");
        return Ok(());
    };

    if !moves.is_empty() {
        state.http.update_role_positions(guild_id, &moves).await?;
    }

    Ok(())
}

// discord needs a position for every role between the old and new spot, not just the moved one
fn moves_above(
    mut roles: Vec<(Id<RoleMarker>, i64)>,
    role_id: Id<RoleMarker>,
    anchor_id: Id<RoleMarker>,
) -> Option<Vec<RolePosition>> {
    // roles sharing a position are ordered by id, older ones higher
    roles.sort_by_key(|&(id, position)| (position, Reverse(id)));

    let from = roles.iter().position(|(id, _)| *id == role_id)?;
    let anchor = roles.iter().position(|(id, _)| *id == anchor_id)?;

    if from == anchor || from == anchor + 1 {
        return Some(Vec::new());
    }

    let affected = if from < anchor {
        &roles[from..=anchor]
    } else {
        &roles[anchor + 1..=from]
    };

    let mut ids: Vec<_> = affected.iter().map(|(id, _)| *id).collect();
    if from < anchor {
        ids.rotate_left(1);
    } else {
        ids.rotate_right(1);
    }

    let mut next = 0;
    let moves = ids.into_iter().zip(affected).map(|(id, (_, slot))| {
        let position = u64::try_from(*slot).unwrap_or(0).max(next);
        next = position + 1;

        RolePosition { id, position }
    });

    Some(moves.collect())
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

    fn moves(roles: &[(u64, i64)], role_id: u64, anchor_id: u64) -> Option<Vec<(u64, u64)>> {
        let roles = roles
            .iter()
            .map(|&(id, position)| (Id::new(id), position))
            .collect();
        let moves = moves_above(roles, Id::new(role_id), Id::new(anchor_id))?;

        Some(
            moves
                .iter()
                .map(|role| (role.id.get(), role.position))
                .collect(),
        )
    }

    #[test]
    fn new_roles_move_up_to_an_anchor_directly_below_the_bot() {
        let (everyone, other, anchor, bot, new) = (1, 2, 3, 4, 9);
        let roles = [(everyone, 0), (new, 1), (other, 2), (anchor, 3), (bot, 4)];

        assert_eq!(
            moves(&roles, new, anchor),
            Some(vec![(other, 1), (anchor, 2), (new, 3)])
        );
    }

    #[test]
    fn roles_far_above_the_anchor_move_down_to_it() {
        let roles = [(1, 0), (2, 1), (3, 2), (4, 3), (9, 4)];

        assert_eq!(moves(&roles, 9, 2), Some(vec![(9, 2), (3, 3), (4, 4)]));
    }

    #[test]
    fn roles_sharing_a_position_get_their_own() {
        let roles = [(1, 0), (2, 1), (9, 1), (3, 2)];

        assert_eq!(moves(&roles, 9, 3), Some(vec![(2, 1), (3, 2), (9, 3)]));
    }

    #[test]
    fn placed_roles_stay_put() {
        assert_eq!(moves(&[(1, 0), (2, 1), (9, 2)], 9, 2), Some(vec![]));
    }

    #[test]
    fn a_missing_anchor_moves_nothing() {
        assert_eq!(moves(&[(1, 0), (9, 1)], 9, 5), None);
    }
}
