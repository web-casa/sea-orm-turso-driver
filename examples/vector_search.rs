//! Turso native `F32_BLOB` cosine similarity search through Sea-ORM 2.0.

use sea_orm::{ConnectionTrait, DbBackend, Statement};
use sea_orm_turso_driver::{
    cosine_distance_to_similarity, vector_distance_cos_sql, TursoConnectOptions, TursoDatabase,
    VectorF32,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = TursoDatabase::connect(TursoConnectOptions::in_memory()).await?;

    db.execute_unprepared(
        "CREATE TABLE kb (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            title TEXT NOT NULL,
            embedding F32_BLOB(3) NULL
        );",
    )
    .await?;

    let docs = [
        ("Turso embedded engine", vec![1.0, 0.0, 0.0]),
        ("Sea-ORM 2.0 entities", vec![0.8, 0.6, 0.0]),
        ("CSS grid layouts", vec![0.0, 0.0, 1.0]),
    ];

    for (title, raw) in docs {
        let v = VectorF32::with_dim(raw, 3)?.into_normalized()?;
        db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO kb (title, embedding) VALUES (?1, ?2)",
            [title.into(), v.into_sea_value()],
        ))
        .await?;
    }

    let query_vec = VectorF32::with_dim(vec![0.95, 0.31, 0.0], 3)?.into_normalized()?;
    let dist_expr = vector_distance_cos_sql("embedding", 1)?;
    let sql = format!(
        "SELECT title, {dist_expr} AS dist FROM kb WHERE embedding IS NOT NULL ORDER BY dist ASC"
    );
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql,
            [query_vec.into_sea_value()],
        ))
        .await?;

    for row in rows {
        let title: String = row.try_get("", "title")?;
        let dist: f64 = row.try_get("", "dist")?;
        println!(
            "{title}: similarity={:.4}",
            cosine_distance_to_similarity(dist)
        );
    }

    Ok(())
}
