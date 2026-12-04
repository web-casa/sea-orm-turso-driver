//! Running `sea-orm-migration 2.0` against embedded Turso without `sqlx-sqlite`.

use sea_orm::sea_query::{ColumnDef, Table};
use sea_orm_migration::prelude::*;
use sea_orm_turso_driver::schema::{has_column, has_table};
use sea_orm_turso_driver::{TursoConnectOptions, TursoDatabase};

#[derive(DeriveIden)]
enum Users {
    Table,
    Id,
    Email,
}

#[derive(DeriveMigrationName)]
struct M0001CreateUsers;

#[async_trait::async_trait]
impl MigrationTrait for M0001CreateUsers {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Users::Table)
                    .if_not_exists()
                    .col(
                        ColumnDef::new(Users::Id)
                            .integer()
                            .not_null()
                            .auto_increment()
                            .primary_key(),
                    )
                    .col(
                        ColumnDef::new(Users::Email)
                            .string()
                            .not_null()
                            .unique_key(),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Users::Table).if_exists().to_owned())
            .await
    }
}

struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(M0001CreateUsers)]
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = TursoDatabase::connect(TursoConnectOptions::in_memory()).await?;
    Migrator::up(&db, None).await?;
    println!(
        "users table exists={}, email column exists={}",
        has_table(&db, "users").await?,
        has_column(&db, "users", "email").await?
    );
    Ok(())
}
