#![cfg(feature = "vector")]

use sea_orm::{ConnectionTrait, DbBackend, Statement};
use sea_orm_turso_driver::{
    cosine_distance_to_similarity, hybrid_score, vector_distance_cos_sql, TursoConnectOptions,
    TursoDatabase, VectorF32,
};

#[tokio::test]
async fn turso_f32_blob_binary_and_literal_vector_search_with_null_and_space_isolation() {
    let db = TursoDatabase::connect(TursoConnectOptions::in_memory())
        .await
        .expect("connect");

    db.execute_unprepared(
        r#"
        CREATE TABLE docs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            title TEXT NOT NULL,
            embedding_space TEXT NOT NULL,
            embedding F32_BLOB(4) NULL
        );
        "#,
    )
    .await
    .expect("create docs");

    let v_rust = VectorF32::with_dim(vec![1.0, 0.0, 0.0, 0.0], 4)
        .expect("rust vec")
        .into_normalized()
        .expect("norm");
    let v_mixed = VectorF32::with_dim(vec![0.8, 0.6, 0.0, 0.0], 4)
        .expect("mixed vec")
        .into_normalized()
        .expect("norm");
    let v_other = VectorF32::with_dim(vec![0.0, 0.0, 1.0, 0.0], 4)
        .expect("other vec")
        .into_normalized()
        .expect("norm");

    // 1. Insert using zero-overhead binary blob binding (`into_sea_value`)
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO docs (title, embedding_space, embedding) VALUES (?1, 'space_v1', ?2)",
        ["pure-rust-turso".into(), v_rust.clone().into_sea_value()],
    ))
    .await
    .expect("insert binary blob");

    // 2. Insert using `vector32(?2)` text literal helper
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO docs (title, embedding_space, embedding) VALUES (?1, 'space_v1', vector32(?2))",
        ["sea-orm-guide".into(), v_mixed.to_turso_literal().into()],
    ))
    .await
    .expect("insert literal");

    // 3. Insert an orthogonal vector in the same space, a row in a different space, and a NULL row
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO docs (title, embedding_space, embedding) VALUES (?1, 'space_v1', ?2)",
        ["unrelated-doc".into(), v_other.into_sea_value()],
    ))
    .await
    .expect("insert other");
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO docs (title, embedding_space, embedding) VALUES (?1, 'legacy_v0', ?2)",
        ["legacy-space-doc".into(), v_rust.clone().into_sea_value()],
    ))
    .await
    .expect("insert legacy");
    db.execute_unprepared(
        "INSERT INTO docs (title, embedding_space, embedding) VALUES ('null-embedding-doc', 'space_v1', NULL)",
    )
    .await
    .expect("insert null");

    // Query using validated `vector_distance_cos_sql` + binary blob binding + `embedding IS NOT NULL`
    // + `embedding_space = 'space_v1'` isolation!
    let dist_expr = vector_distance_cos_sql("embedding", 1).expect("sql expr");
    let query_sql = format!(
        "SELECT title, embedding, {dist_expr} AS dist
         FROM docs
         WHERE embedding_space = ?2 AND embedding IS NOT NULL
         ORDER BY dist ASC"
    );

    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            query_sql,
            [v_rust.clone().into_sea_value(), "space_v1".into()],
        ))
        .await
        .expect("vector search");

    assert_eq!(rows.len(), 3);
    let titles: Vec<String> = rows
        .iter()
        .map(|r| r.try_get::<String>("", "title").expect("title"))
        .collect();
    assert_eq!(
        titles,
        vec!["pure-rust-turso", "sea-orm-guide", "unrelated-doc"]
    );

    let top_dist: f64 = rows[0].try_get("", "dist").expect("dist");
    let top_sim = cosine_distance_to_similarity(top_dist);
    assert!(
        top_sim > 0.999,
        "expected near-1.0 similarity, got {top_sim}"
    );

    let blended = hybrid_score(top_sim, 0.5, 0.7).expect("hybrid");
    assert!((blended - 0.85).abs() < 0.01);

    // Read back F32_BLOB column bytes and decode cleanly via `VectorF32::from_f32_blob`
    let raw_blob: Vec<u8> = rows[0].try_get("", "embedding").expect("embedding blob");
    let decoded = VectorF32::from_f32_blob(&raw_blob).expect("decode blob");
    assert_eq!(decoded, v_rust);
}
