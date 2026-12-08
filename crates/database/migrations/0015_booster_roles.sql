ALTER TABLE guild_settings
ADD COLUMN booster_roles_enabled BOOLEAN NOT NULL DEFAULT FALSE AFTER translation_language,
ADD COLUMN booster_role_anchor_id BIGINT UNSIGNED NULL AFTER booster_roles_enabled;

CREATE TABLE booster_roles (
    guild_id BIGINT UNSIGNED NOT NULL,
    user_id BIGINT UNSIGNED NOT NULL,
    role_id BIGINT UNSIGNED NULL,
    name VARCHAR(100) NOT NULL,
    primary_color INT UNSIGNED NOT NULL,
    secondary_color INT UNSIGNED NULL,
    holographic BOOLEAN NOT NULL DEFAULT FALSE,
    icon MEDIUMTEXT NULL,
    unicode_emoji VARCHAR(32) NULL,
    created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP,
    PRIMARY KEY (guild_id, user_id)
);
