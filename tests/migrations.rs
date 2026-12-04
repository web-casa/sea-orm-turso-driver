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

#[tokio::test]
async fn sea_schema_sqlite_probe_queries_decode_as_bool() {
    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

    let db = TursoDatabase::connect(TursoConnectOptions::in_memory())
        .await
        .expect("connect");

    Migrator::up(&db, None).await.expect("migrator up");

    // Exact query shapes emitted by `sea_schema::sqlite::Sqlite::{has_table, has_column, has_index}`
    // including `has_table`'s `FROM (SELECT ... FROM sqlite_master ...) AS "subquery"` wrapper.
    let subq_tbl_row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT COUNT(*) > 0 AS \"has_table\" FROM (SELECT \"name\" AS \"table_name\" FROM \"sqlite_master\" WHERE \"type\" = 'table' AND \"name\" <> 'sqlite_sequence' AND \"table_name\" = ?) AS \"subquery\"",
            ["notes".into()],
        ))
        .await
        .expect("subquery probe table")
        .expect("subquery table row");
    assert!(subq_tbl_row
        .try_get::<bool>("", "has_table")
        .expect("subquery bool has_table"));

    let tbl_row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT COUNT(*) > 0 AS \"has_table\" FROM \"sqlite_master\" WHERE \"type\" = 'table' AND \"name\" = ?",
            ["notes".into()],
        ))
        .await
        .expect("probe table")
        .expect("table row");
    assert!(tbl_row
        .try_get::<bool>("", "has_table")
        .expect("bool has_table"));

    let missing_row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT COUNT(*) > 0 AS \"has_table\" FROM \"sqlite_master\" WHERE \"type\" = 'table' AND \"name\" = ?",
            ["no_such_table".into()],
        ))
        .await
        .expect("probe missing table")
        .expect("missing row");
    assert!(!missing_row
        .try_get::<bool>("", "has_table")
        .expect("bool missing"));

    let col_row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT COUNT(*) > 0 AS \"has_column\" FROM pragma_table_info(?) WHERE \"name\" = ?",
            ["notes".into(), "title".into()],
        ))
        .await
        .expect("probe column")
        .expect("col row");
    assert!(col_row
        .try_get::<bool>("", "has_column")
        .expect("bool has_column"));

    let idx_row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT COUNT(*) > 0 AS \"has_index\" FROM \"sqlite_master\" WHERE \"type\" = 'index' AND \"tbl_name\" = ? AND \"name\" = ?",
            ["notes".into(), "idx_notes_title".into()],
        ))
        .await
        .expect("probe index")
        .expect("idx row");
    assert!(idx_row
        .try_get::<bool>("", "has_index")
        .expect("bool has_index"));

    // Negative check: non-probe projections against sqlite_master must NOT coerce integer -> bool.
    let non_probe = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT 2 AS \"has_table\" FROM \"sqlite_master\" LIMIT 1",
        ))
        .await
        .expect("non-probe query")
        .expect("non-probe row");
    assert_eq!(
        non_probe
            .try_get::<i64>("", "has_table")
            .expect("non-probe i64"),
        2
    );
}
