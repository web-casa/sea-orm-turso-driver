use sea_orm::sea_query::{ColumnDef, Index, Table};
use sea_orm_migration::prelude::*;
#[cfg(feature = "vector")]
use sea_orm_turso_driver::f32_blob_column_type;
use sea_orm_turso_driver::schema::{has_column, has_index, has_table};
use sea_orm_turso_driver::{TursoConnectOptions, TursoDatabase};

#[derive(DeriveIden)]
enum Notes {
    Table,
    Id,
    Title,
    Embedding,
}

#[derive(DeriveMigrationName)]
struct M0001CreateNotes;

#[async_trait::async_trait]
impl MigrationTrait for M0001CreateNotes {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let mut table = Table::create();
        table
            .table(Notes::Table)
            .if_not_exists()
            .col(
                ColumnDef::new(Notes::Id)
                    .integer()
                    .not_null()
                    .auto_increment()
                    .primary_key(),
            )
            .col(ColumnDef::new(Notes::Title).string().not_null());

        #[cfg(feature = "vector")]
        {
            let vec_col = f32_blob_column_type(384).map_err(|e| DbErr::Custom(e.to_string()))?;
            table.col(ColumnDef::new(Notes::Embedding).custom(match vec_col {
                sea_orm::sea_query::ColumnType::Custom(iden) => iden,
                _ => unreachable!(),
            }));
        }
        #[cfg(not(feature = "vector"))]
        {
            table.col(ColumnDef::new(Notes::Embedding).binary());
        }

        manager.create_table(table.to_owned()).await?;

        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("idx_notes_title")
                    .table(Notes::Table)
                    .col(Notes::Title)
                    .to_owned(),
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(Notes::Table).if_exists().to_owned())
            .await
    }
}

struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![Box::new(M0001CreateNotes)]
    }
}

#[tokio::test]
async fn sea_orm_migration_up_status_down_refresh_reset_and_schema_helpers() {
    let db = TursoDatabase::connect(TursoConnectOptions::in_memory())
        .await
        .expect("connect");

    assert!(!has_table(&db, "notes").await.expect("has_table before"));

    // Built-in `seaql_migrations.applied_at -> BigInt` rule lets standard Migrator::up/status/down work!
    Migrator::up(&db, None).await.expect("migrator up");

    assert!(has_table(&db, "NOTES")
        .await
        .expect("has_table case-insensitive"));
    assert!(has_column(&db, "notes", "title")
        .await
        .expect("has_column title"));
    assert!(has_column(&db, "notes", "embedding")
        .await
        .expect("has_column embedding"));
    assert!(!has_column(&db, "notes", "nonexistent")
        .await
        .expect("has_column missing"));
    assert!(has_index(&db, "NOTES", "IDX_NOTES_TITLE")
        .await
        .expect("has_index case-insensitive"));

    let applied = Migrator::get_applied_migrations(&db)
        .await
        .expect("get_applied_migrations");
    assert_eq!(applied.len(), 1);

    // Refresh (down + up)
    Migrator::refresh(&db).await.expect("migrator refresh");
    assert!(has_table(&db, "notes")
        .await
        .expect("has_table after refresh"));

    // Reset (all down)
    Migrator::reset(&db).await.expect("migrator reset");
    assert!(!has_table(&db, "notes")
        .await
        .expect("has_table after reset"));
}
