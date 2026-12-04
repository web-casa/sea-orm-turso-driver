//! Basic Sea-ORM 2.0 CRUD, pagination, and transaction example on embedded Turso.

use sea_orm::entity::prelude::*;
use sea_orm::{ConnectionTrait, PaginatorTrait, QueryOrder, Set, TransactionTrait};
use sea_orm_turso_driver::{TursoConnectOptions, TursoDatabase};

mod task {
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "tasks")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub title: String,
        pub done: bool,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = TursoDatabase::connect(TursoConnectOptions::in_memory()).await?;

    db.execute_unprepared(
        "CREATE TABLE tasks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            title VARCHAR NOT NULL,
            done BOOLEAN NOT NULL
        );",
    )
    .await?;

    let txn = db.begin().await?;
    for title in ["Write Turso driver", "Add F32_BLOB vectors", "Ship v0.1.0"] {
        task::ActiveModel {
            title: Set(title.to_string()),
            done: Set(false),
            ..Default::default()
        }
        .insert(&txn)
        .await?;
    }
    txn.commit().await?;

    let paginator = task::Entity::find()
        .order_by_asc(task::Column::Id)
        .paginate(&db, 2);
    let total = paginator.num_items().await?;
    let first_page = paginator.fetch_page(0).await?;
    println!("Total tasks: {total}, first page: {first_page:?}");

    Ok(())
}
