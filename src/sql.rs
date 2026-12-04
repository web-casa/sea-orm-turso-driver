//! Lightweight lexical SQL helpers for statement classification.
//!
//! All scanners skip single-quoted strings, double-quoted identifiers, backtick/bracket
//! identifiers, `--` line comments, and `/* ... */` block comments so string literals or
//! comments never misclassify a statement.

/// Tokenize top-level SQL keywords/delimiters while ignoring literals and comments.
#[derive(Debug, PartialEq, Eq)]
enum LexItem<'a> {
    Word(&'a str),
    QuotedIdent(&'a str),
    Number(&'a str),
    LParen,
    RParen,
    Semicolon,
    Symbol(u8),
    Other,
}

fn lex_sql(sql: &str) -> Vec<LexItem<'_>> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut items = Vec::new();

    while i < len {
        let b = bytes[i];
        // Skip whitespace
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Line comment: -- ...\n
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment: /* ... */
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        // Quoted strings ('...') vs quoted identifiers ("...", `...`)
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            i += 1;
            let content_start = i;
            let mut content_end = len;
            while i < len {
                if bytes[i] == quote {
                    if i + 1 < len && bytes[i + 1] == quote {
                        i += 2; // escaped doubled quote
                        continue;
                    }
                    content_end = i;
                    i += 1;
                    break;
                }
                i += 1;
            }
            if quote == b'\'' {
                items.push(LexItem::Other);
            } else {
                items.push(LexItem::QuotedIdent(&sql[content_start..content_end]));
            }
            continue;
        }
        // Bracketed SQLite identifier: [...]
        if b == b'[' {
            i += 1;
            let content_start = i;
            while i < len && bytes[i] != b']' {
                i += 1;
            }
            let content_end = i;
            if i < len {
                i += 1;
            }
            items.push(LexItem::QuotedIdent(&sql[content_start..content_end]));
            continue;
        }
        if b == b'(' {
            items.push(LexItem::LParen);
            i += 1;
            continue;
        }
        if b == b')' {
            items.push(LexItem::RParen);
            i += 1;
            continue;
        }
        if b == b';' {
            items.push(LexItem::Semicolon);
            i += 1;
            continue;
        }
        // ASCII identifier / keyword
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            items.push(LexItem::Word(&sql[start..i]));
            continue;
        }
        // ASCII integer literal
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
            items.push(LexItem::Number(&sql[start..i]));
            continue;
        }
        items.push(LexItem::Symbol(b));
        i += 1;
    }

    items
}

/// Returns `true` if `sql` contains two or more non-empty SQL statements separated by `;`.
///
/// Single statements with a trailing semicolon (e.g. `INSERT INTO t VALUES (1);`) and
/// `CREATE [TEMP|TEMPORARY] TRIGGER ... BEGIN ...; END;` blocks return `false` so they
/// execute via `prepare` + `execute` and preserve accurate `rows_affected` / `last_insert_id`.
pub(crate) fn has_multiple_statements(sql: &str) -> bool {
    let items = lex_sql(sql);
    let mut statement_count = 0usize;
    let mut current_has_token = false;
    let mut stmt_words: Vec<&str> = Vec::new();
    let mut in_trigger_body = false;
    let mut case_depth: usize = 0;

    for item in items {
        match item {
            LexItem::Word(w) => {
                current_has_token = true;
                if in_trigger_body {
                    if w.eq_ignore_ascii_case("CASE") {
                        case_depth += 1;
                    } else if w.eq_ignore_ascii_case("END") {
                        if case_depth > 0 {
                            case_depth -= 1;
                        } else {
                            in_trigger_body = false;
                        }
                    }
                } else {
                    if stmt_words.len() < 4 {
                        stmt_words.push(w);
                    }
                    let is_create_trigger = stmt_words
                        .first()
                        .is_some_and(|w0| w0.eq_ignore_ascii_case("CREATE"))
                        && (stmt_words
                            .get(1)
                            .is_some_and(|w1| w1.eq_ignore_ascii_case("TRIGGER"))
                            || (stmt_words.get(1).is_some_and(|w1| {
                                w1.eq_ignore_ascii_case("TEMP")
                                    || w1.eq_ignore_ascii_case("TEMPORARY")
                            }) && stmt_words
                                .get(2)
                                .is_some_and(|w2| w2.eq_ignore_ascii_case("TRIGGER"))));
                    if is_create_trigger && w.eq_ignore_ascii_case("BEGIN") {
                        in_trigger_body = true;
                        case_depth = 0;
                    }
                }
            }
            LexItem::Semicolon => {
                if !in_trigger_body && current_has_token {
                    statement_count += 1;
                    current_has_token = false;
                    stmt_words.clear();
                }
            }
            LexItem::QuotedIdent(_)
            | LexItem::Number(_)
            | LexItem::LParen
            | LexItem::RParen
            | LexItem::Symbol(_)
            | LexItem::Other => {
                current_has_token = true;
            }
        }
    }
    if current_has_token {
        statement_count += 1;
    }
    statement_count >= 2
}

/// Strict read-only whitelist for routing non-transactional queries to a WAL read pool.
///
/// Because Sea-ORM routes `INSERT/UPDATE/DELETE ... RETURNING` through `ProxyDatabaseTrait::query()`,
/// this function NEVER assumes `query()` is read-only. Only single-statement `SELECT` or
/// `EXPLAIN QUERY PLAN SELECT` without any mutation/DDL/transaction/PRAGMA/RETURNING keywords
/// are admitted.
pub(crate) fn is_strictly_read_only_sql(sql: &str) -> bool {
    if has_multiple_statements(sql) {
        return false;
    }
    let items = lex_sql(sql);
    let Some(LexItem::Word(first)) = items.first() else {
        return false;
    };

    let words: Vec<&str> = items
        .iter()
        .filter_map(|item| match item {
            LexItem::Word(w) => Some(*w),
            _ => None,
        })
        .collect();

    let allowed_start = if first.eq_ignore_ascii_case("SELECT") {
        true
    } else if first.eq_ignore_ascii_case("EXPLAIN") {
        words
            .get(1)
            .is_some_and(|w| w.eq_ignore_ascii_case("QUERY"))
            && words.get(2).is_some_and(|w| w.eq_ignore_ascii_case("PLAN"))
            && words
                .get(3)
                .is_some_and(|w| w.eq_ignore_ascii_case("SELECT"))
    } else {
        false
    };

    if !allowed_start {
        return false;
    }

    const FORBIDDEN_KEYWORDS: &[&str] = &[
        "INSERT",
        "UPDATE",
        "DELETE",
        "REPLACE",
        "RETURNING",
        "CREATE",
        "DROP",
        "ALTER",
        "ATTACH",
        "DETACH",
        "VACUUM",
        "REINDEX",
        "PRAGMA",
        "BEGIN",
        "COMMIT",
        "ROLLBACK",
        "SAVEPOINT",
        "RELEASE",
    ];

    !words.iter().any(|w| {
        FORBIDDEN_KEYWORDS
            .iter()
            .any(|kw| w.eq_ignore_ascii_case(kw))
    })
}

/// Returns `true` when the main statement is `INSERT` or `REPLACE` (including `WITH ... INSERT/REPLACE`),
/// while ignoring function names like `replace(...)` inside CTE definitions.
pub(crate) fn is_insert_statement(sql: &str) -> bool {
    let items = lex_sql(sql);
    let Some(LexItem::Word(first)) = items.first() else {
        return false;
    };
    if first.eq_ignore_ascii_case("INSERT") || first.eq_ignore_ascii_case("REPLACE") {
        return true;
    }
    if !first.eq_ignore_ascii_case("WITH") {
        return false;
    }

    // Walk top-level tokens (paren depth == 0) after `WITH` to find the main DML keyword.
    let mut paren_depth: usize = 0;
    for item in items.iter().skip(1) {
        match item {
            LexItem::LParen => paren_depth += 1,
            LexItem::RParen => paren_depth = paren_depth.saturating_sub(1),
            LexItem::Word(w) if paren_depth == 0 => {
                if w.eq_ignore_ascii_case("INSERT") || w.eq_ignore_ascii_case("REPLACE") {
                    return true;
                }
                if w.eq_ignore_ascii_case("SELECT")
                    || w.eq_ignore_ascii_case("UPDATE")
                    || w.eq_ignore_ascii_case("DELETE")
                    || w.eq_ignore_ascii_case("VALUES")
                {
                    return false;
                }
            }
            _ => {}
        }
    }
    false
}

/// Returns `true` when any top-level statement in `sql` is a manual transaction-control statement
/// (`BEGIN`, `COMMIT`, `END`, `ROLLBACK`, `SAVEPOINT`, `RELEASE`), while ignoring `BEGIN ... END`
/// inside `CREATE [TEMP|TEMPORARY] TRIGGER` bodies, string literals, and comments.
pub(crate) fn contains_manual_tx_control(sql: &str) -> bool {
    let items = lex_sql(sql);
    let mut stmt_words: Vec<&str> = Vec::new();
    let mut at_stmt_start = true;
    let mut in_trigger_body = false;
    let mut case_depth: usize = 0;

    for item in items {
        match item {
            LexItem::Word(w) => {
                if in_trigger_body {
                    if w.eq_ignore_ascii_case("CASE") {
                        case_depth += 1;
                    } else if w.eq_ignore_ascii_case("END") {
                        if case_depth > 0 {
                            case_depth -= 1;
                        } else {
                            in_trigger_body = false;
                        }
                    }
                    continue;
                }
                if at_stmt_start {
                    at_stmt_start = false;
                    if w.eq_ignore_ascii_case("BEGIN")
                        || w.eq_ignore_ascii_case("COMMIT")
                        || w.eq_ignore_ascii_case("END")
                        || w.eq_ignore_ascii_case("ROLLBACK")
                        || w.eq_ignore_ascii_case("SAVEPOINT")
                        || w.eq_ignore_ascii_case("RELEASE")
                    {
                        return true;
                    }
                }
                if stmt_words.len() < 4 {
                    stmt_words.push(w);
                }
                let is_create_trigger = stmt_words
                    .first()
                    .is_some_and(|w0| w0.eq_ignore_ascii_case("CREATE"))
                    && (stmt_words
                        .get(1)
                        .is_some_and(|w1| w1.eq_ignore_ascii_case("TRIGGER"))
                        || (stmt_words.get(1).is_some_and(|w1| {
                            w1.eq_ignore_ascii_case("TEMP") || w1.eq_ignore_ascii_case("TEMPORARY")
                        }) && stmt_words
                            .get(2)
                            .is_some_and(|w2| w2.eq_ignore_ascii_case("TRIGGER"))));
                if is_create_trigger && w.eq_ignore_ascii_case("BEGIN") {
                    in_trigger_body = true;
                    case_depth = 0;
                }
            }
            LexItem::Semicolon => {
                if !in_trigger_body {
                    at_stmt_start = true;
                    stmt_words.clear();
                }
            }
            LexItem::QuotedIdent(_)
            | LexItem::Number(_)
            | LexItem::LParen
            | LexItem::RParen
            | LexItem::Symbol(_)
            | LexItem::Other => {
                if !in_trigger_body {
                    at_stmt_start = false;
                }
            }
        }
    }
    false
}

/// Returns `true` when an `INSERT` statement includes an `ON CONFLICT ... DO UPDATE` upsert clause.
pub(crate) fn is_upsert_statement(sql: &str) -> bool {
    if !is_insert_statement(sql) {
        return false;
    }
    let items = lex_sql(sql);
    let words: Vec<&str> = items
        .iter()
        .filter_map(|item| match item {
            LexItem::Word(w) => Some(*w),
            _ => None,
        })
        .collect();

    let mut saw_on_conflict = false;
    for pair in words.windows(2) {
        if pair[0].eq_ignore_ascii_case("ON") && pair[1].eq_ignore_ascii_case("CONFLICT") {
            saw_on_conflict = true;
        } else if saw_on_conflict
            && pair[0].eq_ignore_ascii_case("DO")
            && pair[1].eq_ignore_ascii_case("UPDATE")
        {
            return true;
        }
    }
    false
}

/// Returns `true` when the SQL lexically references the `seaql_migrations` table identifier
/// (unquoted, double-quoted, backtick-quoted, or bracket-quoted), ignoring comments, string
/// literals, and unrelated table names that merely contain `seaql_migrations` as a substring.
pub(crate) fn mentions_seaql_migrations(sql: &str) -> bool {
    lex_sql(sql).into_iter().any(|item| match item {
        LexItem::Word(ident) | LexItem::QuotedIdent(ident) => {
            ident.eq_ignore_ascii_case("seaql_migrations")
        }
        _ => false,
    })
}

/// Returns `true` when `sql` matches the single-statement `sea-schema` SQLite probe shape:
///
/// - `SELECT COUNT(*) > 0 AS "has_table" FROM (SELECT ... FROM sqlite_master ...) ...`
/// - `SELECT COUNT(*) > 0 AS "has_table" FROM sqlite_master ...`
/// - `SELECT COUNT(*) > 0 AS "has_column" FROM pragma_table_info(?) ...`
/// - `SELECT COUNT(*) > 0 AS "has_index" FROM sqlite_master ...`
///
/// Rejects multi-statement SQL, CTEs (`WITH ...`), write statements (`INSERT`/`UPDATE`/`DELETE`),
/// `JOIN`s, `EXISTS(...)` subqueries on non-catalog tables, and arbitrary projections such as
/// `SELECT 2 AS has_table FROM sqlite_master`.
pub(crate) fn is_sqlite_schema_probe_query(sql: &str) -> bool {
    if has_multiple_statements(sql) {
        return false;
    }
    let items = lex_sql(sql);

    // Reject any comma (eliminates all implicit comma joins at any depth) and any
    // JOIN / compound / EXISTS / CTE / grouping keyword anywhere in the query.
    if items.iter().any(|it| {
        matches!(it, LexItem::Symbol(b','))
            || matches!(
                it,
                LexItem::Word(w)
                    if w.eq_ignore_ascii_case("JOIN")
                        || w.eq_ignore_ascii_case("UNION")
                        || w.eq_ignore_ascii_case("INTERSECT")
                        || w.eq_ignore_ascii_case("EXCEPT")
                        || w.eq_ignore_ascii_case("EXISTS")
                        || w.eq_ignore_ascii_case("WITH")
                        || w.eq_ignore_ascii_case("GROUP")
                        || w.eq_ignore_ascii_case("HAVING")
            )
    }) {
        return false;
    }

    let select_count = items
        .iter()
        .filter(|it| matches!(it, LexItem::Word(w) if w.eq_ignore_ascii_case("SELECT")))
        .count();
    let from_count = items
        .iter()
        .filter(|it| matches!(it, LexItem::Word(w) if w.eq_ignore_ascii_case("FROM")))
        .count();

    let is_word = |it: Option<&LexItem<'_>>, kw: &str| matches!(it, Some(LexItem::Word(w)) if w.eq_ignore_ascii_case(kw));
    let is_ident = |it: Option<&LexItem<'_>>, name: &str| {
        matches!(
            it,
            Some(LexItem::Word(w) | LexItem::QuotedIdent(w)) if w.eq_ignore_ascii_case(name)
        )
    };
    let is_probe_alias = |it: Option<&LexItem<'_>>| {
        matches!(
            it,
            Some(LexItem::Word(w) | LexItem::QuotedIdent(w))
                if w.eq_ignore_ascii_case("has_table")
                    || w.eq_ignore_ascii_case("has_column")
                    || w.eq_ignore_ascii_case("has_index")
        )
    };
    let is_catalog_table = |it: Option<&LexItem<'_>>| {
        is_ident(it, "sqlite_master")
            || is_ident(it, "sqlite_schema")
            || is_ident(it, "pragma_table_info")
    };

    // Match exact prefix: SELECT COUNT ( * ) > 0 [AS] <has_table|has_column|has_index> FROM ...
    if !is_word(items.first(), "SELECT")
        || !is_word(items.get(1), "COUNT")
        || !matches!(items.get(2), Some(LexItem::LParen))
        || !matches!(items.get(3), Some(LexItem::Symbol(b'*')))
        || !matches!(items.get(4), Some(LexItem::RParen))
        || !matches!(items.get(5), Some(LexItem::Symbol(b'>')))
        || !matches!(items.get(6), Some(LexItem::Number("0")))
    {
        return false;
    }

    let mut pos = 7usize;
    if is_word(items.get(pos), "AS") {
        pos += 1;
    }
    if !is_probe_alias(items.get(pos)) {
        return false;
    }
    pos += 1;

    if !is_word(items.get(pos), "FROM") {
        return false;
    }
    pos += 1;

    // Case 1: Direct FROM sqlite_master | sqlite_schema | pragma_table_info(...)
    // Must contain exactly 1 SELECT and 1 FROM (no nested subqueries anywhere in WHERE).
    if is_catalog_table(items.get(pos)) {
        if select_count != 1 || from_count != 1 {
            return false;
        }
        let mut after_source = pos + 1;
        if is_ident(items.get(pos), "pragma_table_info") {
            if !matches!(items.get(after_source), Some(LexItem::LParen)) {
                return false;
            }
            let mut depth = 1usize;
            after_source += 1;
            while after_source < items.len() && depth > 0 {
                match items[after_source] {
                    LexItem::LParen => depth += 1,
                    LexItem::RParen => depth -= 1,
                    _ => {}
                }
                after_source += 1;
            }
            if depth != 0 {
                return false;
            }
        }
        // Optional `[AS] <alias>` before WHERE / trailing semicolon
        if is_word(items.get(after_source), "AS") {
            after_source += 1;
            if matches!(
                items.get(after_source),
                Some(LexItem::Word(_) | LexItem::QuotedIdent(_))
            ) {
                after_source += 1;
            } else {
                return false;
            }
        } else if let Some(LexItem::Word(w) | LexItem::QuotedIdent(w)) = items.get(after_source) {
            if !w.eq_ignore_ascii_case("WHERE") {
                after_source += 1;
            }
        }
        return matches!(items.get(after_source), None | Some(LexItem::Semicolon))
            || is_word(items.get(after_source), "WHERE");
    }

    // Case 2: sea-schema `has_table` subquery:
    // FROM ( SELECT ... FROM sqlite_master | sqlite_schema ... ) [AS <alias>] [WHERE ...] [;]
    // Must contain exactly 2 SELECTs and 2 FROMs (no nested subqueries anywhere inside WHERE).
    if matches!(items.get(pos), Some(LexItem::LParen)) && is_word(items.get(pos + 1), "SELECT") {
        if select_count != 2 || from_count != 2 {
            return false;
        }
        let mut depth = 1usize;
        let mut idx = pos + 2;
        let mut saw_catalog_from = false;
        while idx < items.len() && depth > 0 {
            match items[idx] {
                LexItem::LParen => depth += 1,
                LexItem::RParen => depth -= 1,
                LexItem::Word(w)
                    if depth == 1
                        && !saw_catalog_from
                        && w.eq_ignore_ascii_case("FROM")
                        && (is_ident(items.get(idx + 1), "sqlite_master")
                            || is_ident(items.get(idx + 1), "sqlite_schema")) =>
                {
                    saw_catalog_from = true;
                }
                _ => {}
            }
            idx += 1;
        }
        if depth != 0 || !saw_catalog_from {
            return false;
        }
        // Validate the remainder after the closing `)` of the subquery: only optional
        // `[AS] <alias>` followed by end-of-query, `;`, or `WHERE`.
        let mut after_subq = idx;
        if is_word(items.get(after_subq), "AS") {
            after_subq += 1;
            if matches!(
                items.get(after_subq),
                Some(LexItem::Word(_) | LexItem::QuotedIdent(_))
            ) {
                after_subq += 1;
            } else {
                return false;
            }
        } else if let Some(LexItem::Word(w) | LexItem::QuotedIdent(w)) = items.get(after_subq) {
            if !w.eq_ignore_ascii_case("WHERE") {
                after_subq += 1;
            }
        }
        return matches!(items.get(after_subq), None | Some(LexItem::Semicolon))
            || is_word(items.get(after_subq), "WHERE");
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_statement_detection_handles_quotes_comments_triggers_and_trailing_semicolon() {
        assert!(!has_multiple_statements("INSERT INTO t VALUES ('a;b');"));
        assert!(!has_multiple_statements(
            "-- comment; still single\nSELECT 1;"
        ));
        assert!(!has_multiple_statements(
            "/* a; b; c */ UPDATE t SET x = 1;"
        ));
        assert!(!has_multiple_statements(
            "CREATE TRIGGER trg AFTER INSERT ON t BEGIN INSERT INTO log VALUES (NEW.id); UPDATE stats SET c = c + 1; END;"
        ));
        assert!(has_multiple_statements(
            "CREATE TABLE a (id INT); CREATE TABLE b (id INT);"
        ));
        assert!(has_multiple_statements(
            "INSERT INTO a VALUES (1); DELETE FROM a"
        ));
    }

    #[test]
    fn read_only_whitelist_rejects_returning_mutations_and_pragmas() {
        assert!(is_strictly_read_only_sql(
            "SELECT * FROM users WHERE id = ?1"
        ));
        assert!(is_strictly_read_only_sql(
            "-- leading comment\nSELECT 'INSERT INTO fake' AS note FROM users"
        ));
        assert!(is_strictly_read_only_sql(
            "EXPLAIN QUERY PLAN SELECT id FROM users"
        ));

        assert!(!is_strictly_read_only_sql("(SELECT 1)"));
        assert!(!is_strictly_read_only_sql(
            "INSERT INTO users (name) VALUES ('a') RETURNING id"
        ));
        assert!(!is_strictly_read_only_sql(
            "UPDATE users SET name = 'b' RETURNING id"
        ));
        assert!(!is_strictly_read_only_sql(
            "DELETE FROM users WHERE id = 1 RETURNING id"
        ));
        assert!(!is_strictly_read_only_sql(
            "WITH cte AS (SELECT 1) INSERT INTO t SELECT * FROM cte"
        ));
        assert!(!is_strictly_read_only_sql("PRAGMA journal_mode = WAL"));
        assert!(!is_strictly_read_only_sql("SELECT 1; DELETE FROM users"));
    }

    #[test]
    fn insert_detection_distinguishes_cte_dml_from_replace_function() {
        assert!(is_insert_statement("INSERT INTO t VALUES (1)"));
        assert!(is_insert_statement("REPLACE INTO t VALUES (1)"));
        assert!(is_insert_statement(
            "WITH c AS (SELECT 1) INSERT INTO t SELECT * FROM c"
        ));
        assert!(!is_insert_statement(
            "WITH c AS (SELECT replace(x, 'a', 'b') FROM t) DELETE FROM t WHERE id IN (SELECT 1 FROM c)"
        ));
        assert!(!is_insert_statement(
            "WITH c AS (SELECT replace(x, 'a', 'b') FROM t) UPDATE t SET x = 'z'"
        ));
    }

    #[test]
    fn manual_tx_control_and_upsert_detection() {
        assert!(contains_manual_tx_control("BEGIN"));
        assert!(contains_manual_tx_control("BEGIN IMMEDIATE TRANSACTION"));
        assert!(contains_manual_tx_control("COMMIT;"));
        assert!(contains_manual_tx_control("END TRANSACTION"));
        assert!(contains_manual_tx_control("ROLLBACK TO sp1"));
        assert!(contains_manual_tx_control("SAVEPOINT sp1"));
        assert!(contains_manual_tx_control("RELEASE SAVEPOINT sp1"));
        assert!(contains_manual_tx_control("SELECT 1; BEGIN"));

        assert!(!contains_manual_tx_control("SELECT 'BEGIN COMMIT'"));
        assert!(!contains_manual_tx_control(
            "CREATE TRIGGER trg AFTER INSERT ON t BEGIN INSERT INTO log VALUES (NEW.id); END;"
        ));
        assert!(!contains_manual_tx_control("INSERT INTO t VALUES (1)"));

        assert!(is_upsert_statement(
            "INSERT INTO kv (k, v) VALUES ('a', '1') ON CONFLICT (k) DO UPDATE SET v = excluded.v"
        ));
        assert!(!is_upsert_statement(
            "INSERT INTO kv (k, v) VALUES ('a', '1') ON CONFLICT (k) DO NOTHING"
        ));
        assert!(!is_upsert_statement(
            "INSERT INTO kv (k, v) VALUES ('a', '1')"
        ));
    }

    #[test]
    fn seaql_migrations_detection_uses_exact_lexical_identifiers() {
        assert!(mentions_seaql_migrations(
            "SELECT \"version\", \"applied_at\" FROM \"seaql_migrations\""
        ));
        assert!(mentions_seaql_migrations(
            "SELECT version, applied_at FROM seaql_migrations"
        ));
        assert!(mentions_seaql_migrations(
            "SELECT * FROM [seaql_migrations]"
        ));
        assert!(!mentions_seaql_migrations(
            "SELECT applied_at FROM my_seaql_migrations_archive"
        ));
        assert!(!mentions_seaql_migrations(
            "-- mentions seaql_migrations in comment\nSELECT applied_at FROM audit_logs"
        ));
        assert!(!mentions_seaql_migrations(
            "SELECT 'seaql_migrations' AS tag, applied_at FROM audit_logs"
        ));
    }

    #[test]
    fn sqlite_schema_probe_detection_uses_exact_lexical_identifiers() {
        // Exact sea-schema 0.18 SQLite probe shapes (subquery has_table, pragma has_column, direct has_index)
        assert!(is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS \"has_table\" FROM (SELECT \"name\" AS \"table_name\" FROM \"sqlite_master\" WHERE \"type\" = 'table' AND \"name\" <> 'sqlite_sequence' AND \"table_name\" = ?) AS \"subquery\""
        ));
        assert!(is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS \"has_table\" FROM \"sqlite_master\" WHERE \"type\" = 'table'"
        ));
        assert!(is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS \"has_column\" FROM pragma_table_info(?) WHERE \"name\" = ?"
        ));
        assert!(is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS \"has_index\" FROM sqlite_schema WHERE type = 'index'"
        ));

        // Negative cases: non-probe projections, CTEs, JOINs, EXISTS, write statements, literals
        assert!(!is_sqlite_schema_probe_query(
            "SELECT 2 AS has_table FROM sqlite_master LIMIT 1"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT f.has_table, EXISTS(SELECT 1 FROM sqlite_master WHERE name = ?) AS x FROM flags f"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "WITH cte AS (SELECT * FROM sqlite_master) SELECT COUNT(*) > 0 AS has_table FROM cte"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM sqlite_master JOIN other ON other.name = sqlite_master.name"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "INSERT INTO logs SELECT COUNT(*) > 0 AS has_table FROM sqlite_master"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT has_table FROM user_metadata WHERE note = 'sqlite_master'"
        ));
        // Compound set queries and implicit comma joins must be rejected.
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM sqlite_master UNION ALL SELECT 1"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM (SELECT name FROM sqlite_master) AS s UNION SELECT 1"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM sqlite_master, other_table"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM (SELECT name FROM sqlite_master) AS s, other_table"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM (SELECT (SELECT 1 WHERE 1) AS x FROM sqlite_master, other_table) AS s"
        ));
        // Isolated direct & wrapped rejections without commas: EXISTS, nested SELECT/FROM, GROUP BY, HAVING.
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM (SELECT name FROM sqlite_master WHERE EXISTS (SELECT 1 FROM other_table)) AS s"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM sqlite_master WHERE EXISTS (SELECT 1 FROM other_table)"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM (SELECT name FROM sqlite_master WHERE name IN (SELECT name FROM other_table)) AS s"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM sqlite_master WHERE name IN (SELECT name FROM other_table)"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM sqlite_master GROUP BY type"
        ));
        assert!(!is_sqlite_schema_probe_query(
            "SELECT COUNT(*) > 0 AS has_table FROM sqlite_master HAVING COUNT(*) > 1"
        ));
    }
}
