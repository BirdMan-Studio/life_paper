use std::collections::BTreeSet;

use crate::domain::ComponentUnlockMethod;
use sqlx::PgPool;

#[derive(Clone)]
pub struct ComponentUnlockRepository {
    pool: PgPool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UnlockResult {
    Unlocked,
    AlreadyUnlocked,
    InsufficientFunds,
    MissingPrerequisite,
}

impl ComponentUnlockRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list_for_user(&self, user_id: i64) -> Result<BTreeSet<String>, sqlx::Error> {
        let ids = sqlx::query_scalar::<_, String>(
            "SELECT component_id FROM user_unlocked_components WHERE user_id = $1",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(ids.into_iter().collect())
    }

    pub async fn model_count(&self, user_id: i64) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT COUNT(*) FROM organism_models WHERE owner_user_id = $1")
            .bind(user_id)
            .fetch_one(&self.pool)
            .await
    }

    pub async fn unlock_with_methods(
        &self,
        user_id: i64,
        components: &[String],
        required: &[String],
        methods: &[ComponentUnlockMethod],
    ) -> Result<UnlockResult, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;

        sqlx::query(
            "INSERT INTO player_wallets (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(user_id)
        .execute(&mut *transaction)
        .await?;

        let (energy, gold) = sqlx::query_as::<_, (i64, i64)>(
            "SELECT energy_coins, gold_coins FROM player_wallets WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_one(&mut *transaction)
        .await?;

        // Serialize purchases per wallet, then check the whole pack under the lock.
        let owned = sqlx::query_scalar::<_, String>(
            "SELECT component_id FROM user_unlocked_components WHERE user_id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_all(&mut *transaction)
        .await?;
        if components.iter().all(|id| owned.contains(id)) {
            return Ok(UnlockResult::AlreadyUnlocked);
        }
        if !required.iter().all(|id| owned.contains(id)) {
            return Ok(UnlockResult::MissingPrerequisite);
        }

        let mut charge = None;
        for method in methods {
            match method {
                ComponentUnlockMethod::EnergyCoins { amount }
                    if i64::try_from(*amount)
                        .ok()
                        .is_some_and(|cost| energy >= cost) =>
                {
                    charge = Some(("energy_coins", i64::try_from(*amount).unwrap()));
                    break;
                }
                ComponentUnlockMethod::GoldCoins { amount }
                    if i64::try_from(*amount).ok().is_some_and(|cost| gold >= cost) =>
                {
                    charge = Some(("gold_coins", i64::try_from(*amount).unwrap()));
                    break;
                }
                ComponentUnlockMethod::ModelCount { count } => {
                    let saved = sqlx::query_scalar::<_, i64>(
                        "SELECT COUNT(*) FROM organism_models WHERE owner_user_id = $1",
                    )
                    .bind(user_id)
                    .fetch_one(&mut *transaction)
                    .await?;
                    if saved >= i64::from(*count) {
                        charge = Some(("none", 0));
                        break;
                    }
                }
                ComponentUnlockMethod::Achievement { achievement_id } => {
                    let achieved = sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS(SELECT 1 FROM user_achievements WHERE user_id = $1 AND achievement_id = $2)",
                    )
                    .bind(user_id)
                    .bind(achievement_id)
                    .fetch_one(&mut *transaction)
                    .await?;
                    if achieved {
                        charge = Some(("none", 0));
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some((currency, amount)) = charge else {
            transaction.rollback().await?;
            return Ok(UnlockResult::InsufficientFunds);
        };

        let inserted = sqlx::query(
            "INSERT INTO user_unlocked_components (user_id, component_id) SELECT $1, unnest($2::text[]) ON CONFLICT DO NOTHING",
        )
        .bind(user_id)
        .bind(components)
        .execute(&mut *transaction)
        .await?
        .rows_affected() > 0;
        if !inserted {
            transaction.rollback().await?;
            return Ok(UnlockResult::AlreadyUnlocked);
        }
        if currency != "none" {
            sqlx::query(&format!("UPDATE player_wallets SET {currency} = {currency} - $2, updated_at = now() WHERE user_id = $1"))
                .bind(user_id)
                .bind(amount)
                .execute(&mut *transaction)
                .await?;
        }

        transaction.commit().await?;
        Ok(UnlockResult::Unlocked)
    }
}
