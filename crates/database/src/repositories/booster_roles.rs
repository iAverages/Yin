use sqlx::FromRow;

use crate::settings::{BoosterRoleName, RoleColor};
use crate::{Database, DatabaseError};

#[derive(Debug, Clone, FromRow, PartialEq, Eq)]
pub struct BoosterRole {
    pub guild_id: u64,
    pub user_id: u64,
    pub role_id: Option<u64>,
    pub name: String,
    pub primary_color: u32,
    pub secondary_color: Option<u32>,
    pub holographic: bool,
    pub icon: Option<String>,
    pub unicode_emoji: Option<String>,
}

pub struct BoosterRoleStyle {
    pub name: BoosterRoleName,
    pub primary_color: RoleColor,
    pub secondary_color: Option<RoleColor>,
    pub holographic: bool,
}

const COLUMNS: &str = "guild_id, user_id, role_id, name, primary_color, secondary_color, \
                       holographic, icon, unicode_emoji";

pub struct BoosterRoleRepository<'a> {
    database: &'a Database,
}

impl<'a> BoosterRoleRepository<'a> {
    pub fn new(database: &'a Database) -> Self {
        Self { database }
    }

    pub async fn find(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> Result<Option<BoosterRole>, DatabaseError> {
        Ok(sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM booster_roles WHERE guild_id = ? AND user_id = ?"
        ))
        .bind(guild_id)
        .bind(user_id)
        .fetch_optional(self.database.pool())
        .await?)
    }

    pub async fn list(&self, guild_id: u64) -> Result<Vec<BoosterRole>, DatabaseError> {
        Ok(sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM booster_roles WHERE guild_id = ? ORDER BY user_id"
        ))
        .bind(guild_id)
        .fetch_all(self.database.pool())
        .await?)
    }

    pub async fn upsert_style(
        &self,
        guild_id: u64,
        user_id: u64,
        style: &BoosterRoleStyle,
    ) -> Result<(), DatabaseError> {
        sqlx::query(
            r#"
            INSERT INTO booster_roles
                (guild_id, user_id, name, primary_color, secondary_color, holographic)
            VALUES (?, ?, ?, ?, ?, ?)
            ON DUPLICATE KEY UPDATE
                name = VALUES(name),
                primary_color = VALUES(primary_color),
                secondary_color = VALUES(secondary_color),
                holographic = VALUES(holographic)
            "#,
        )
        .bind(guild_id)
        .bind(user_id)
        .bind(style.name.as_str())
        .bind(style.primary_color.get())
        .bind(style.secondary_color.map(RoleColor::get))
        .bind(style.holographic)
        .execute(self.database.pool())
        .await?;

        Ok(())
    }

    /// Replaces the icon on an existing row. Pass at most one of `icon` and `unicode_emoji`.
    pub async fn set_icon(
        &self,
        guild_id: u64,
        user_id: u64,
        icon: Option<&str>,
        unicode_emoji: Option<&str>,
    ) -> Result<(), DatabaseError> {
        sqlx::query(
            "UPDATE booster_roles SET icon = ?, unicode_emoji = ? WHERE guild_id = ? AND user_id = ?",
        )
        .bind(icon)
        .bind(unicode_emoji)
        .bind(guild_id)
        .bind(user_id)
        .execute(self.database.pool())
        .await?;
        Ok(())
    }

    pub async fn set_role_id(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: Option<u64>,
    ) -> Result<(), DatabaseError> {
        sqlx::query("UPDATE booster_roles SET role_id = ? WHERE guild_id = ? AND user_id = ?")
            .bind(role_id)
            .bind(guild_id)
            .bind(user_id)
            .execute(self.database.pool())
            .await?;
        Ok(())
    }

    pub async fn delete(&self, guild_id: u64, user_id: u64) -> Result<bool, DatabaseError> {
        let result = sqlx::query("DELETE FROM booster_roles WHERE guild_id = ? AND user_id = ?")
            .bind(guild_id)
            .bind(user_id)
            .execute(self.database.pool())
            .await?;

        Ok(result.rows_affected() > 0)
    }

    pub async fn find_by_role(
        &self,
        guild_id: u64,
        role_id: u64,
    ) -> Result<Option<BoosterRole>, DatabaseError> {
        Ok(sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM booster_roles WHERE guild_id = ? AND role_id = ?"
        ))
        .bind(guild_id)
        .bind(role_id)
        .fetch_optional(self.database.pool())
        .await?)
    }

    pub async fn is_granted(&self, guild_id: u64, user_id: u64) -> Result<bool, DatabaseError> {
        let granted: Option<u64> = sqlx::query_scalar(
            "SELECT user_id FROM booster_role_grants WHERE guild_id = ? AND user_id = ?",
        )
        .bind(guild_id)
        .bind(user_id)
        .fetch_optional(self.database.pool())
        .await?;

        Ok(granted.is_some())
    }

    pub async fn grant(&self, guild_id: u64, user_id: u64) -> Result<(), DatabaseError> {
        sqlx::query(
            "INSERT INTO booster_role_grants (guild_id, user_id) VALUES (?, ?) \
             ON DUPLICATE KEY UPDATE user_id = VALUES(user_id)",
        )
        .bind(guild_id)
        .bind(user_id)
        .execute(self.database.pool())
        .await?;

        Ok(())
    }

    pub async fn revoke(&self, guild_id: u64, user_id: u64) -> Result<bool, DatabaseError> {
        let result =
            sqlx::query("DELETE FROM booster_role_grants WHERE guild_id = ? AND user_id = ?")
                .bind(guild_id)
                .bind(user_id)
                .execute(self.database.pool())
                .await?;

        Ok(result.rows_affected() > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GuildSettingsRepository;
    use crate::settings::CommandPrefix;

    fn style(name: &str) -> BoosterRoleStyle {
        BoosterRoleStyle {
            name: BoosterRoleName::parse(name).unwrap(),
            primary_color: RoleColor::parse("#ff00aa").unwrap(),
            secondary_color: None,
            holographic: false,
        }
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires DATABASE_URL with permission to create test databases"]
    async fn styles_survive_the_role_being_removed(
        pool: sqlx::MySqlPool,
    ) -> Result<(), DatabaseError> {
        let database = Database { pool };
        let roles = BoosterRoleRepository::new(&database);

        roles.upsert_style(10, 1, &style("Star")).await?;
        roles.set_role_id(10, 1, Some(500)).await?;
        roles.set_icon(10, 1, None, Some("⭐")).await?;
        roles.upsert_style(10, 1, &style("Comet")).await?;

        let saved = roles.find(10, 1).await?.unwrap();
        assert_eq!(saved.role_id, Some(500));
        assert_eq!(saved.name, "Comet");

        roles.set_role_id(10, 1, None).await?;
        assert_eq!(
            roles.find(10, 1).await?.unwrap(),
            BoosterRole {
                guild_id: 10,
                user_id: 1,
                role_id: None,
                name: "Comet".to_owned(),
                primary_color: 0xff00aa,
                secondary_color: None,
                holographic: false,
                icon: None,
                unicode_emoji: Some("⭐".to_owned()),
            }
        );

        roles.upsert_style(20, 1, &style("Other server")).await?;
        assert_eq!(roles.list(10).await?.len(), 1);
        assert!(roles.delete(10, 1).await?);
        assert!(!roles.delete(10, 1).await?);
        assert_eq!(roles.find(10, 1).await?, None);
        Ok(())
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires DATABASE_URL with permission to create test databases"]
    async fn roles_are_found_by_their_discord_role(
        pool: sqlx::MySqlPool,
    ) -> Result<(), DatabaseError> {
        let database = Database { pool };
        let roles = BoosterRoleRepository::new(&database);

        roles.upsert_style(10, 1, &style("Star")).await?;
        roles.set_role_id(10, 1, Some(500)).await?;

        assert_eq!(roles.find_by_role(10, 500).await?.unwrap().user_id, 1);
        assert_eq!(roles.find_by_role(20, 500).await?, None);
        Ok(())
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires DATABASE_URL with permission to create test databases"]
    async fn grants_are_per_server_until_revoked(
        pool: sqlx::MySqlPool,
    ) -> Result<(), DatabaseError> {
        let database = Database { pool };
        let roles = BoosterRoleRepository::new(&database);

        roles.grant(10, 1).await?;
        roles.grant(10, 1).await?;

        assert!(roles.is_granted(10, 1).await?);
        assert!(!roles.is_granted(20, 1).await?);
        assert!(roles.revoke(10, 1).await?);
        assert!(!roles.revoke(10, 1).await?);
        assert!(!roles.is_granted(10, 1).await?);
        Ok(())
    }

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires DATABASE_URL with permission to create test databases"]
    async fn servers_opt_in_to_booster_roles(pool: sqlx::MySqlPool) -> Result<(), DatabaseError> {
        let database = Database { pool };
        let guilds = GuildSettingsRepository::new(&database);

        guilds
            .upsert_prefix(10, &CommandPrefix::parse("?").unwrap())
            .await?;
        let settings = guilds.find_by_guild_id(10).await?.unwrap();
        assert!(!settings.booster_roles_enabled);
        assert_eq!(settings.booster_role_anchor_id, None);

        guilds.set_booster_roles(10, true, Some(42)).await?;
        let settings = guilds.find_by_guild_id(10).await?.unwrap();
        assert!(settings.booster_roles_enabled);
        assert_eq!(settings.booster_role_anchor_id, Some(42));
        assert_eq!(settings.command_prefix.as_deref(), Some("?"));
        Ok(())
    }
}
