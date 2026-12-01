//! The scalar functions, compared with the reference program.

use crate::differential::{same, same_all, same_error};
use crate::reference::{self, TempDir};
use crate::write::Twins;

/// The operands of the tests: each class of value, with its edge cases.
fn operands() -> Vec<&'static str> {
    vec![
        "0",
        "1",
        "-1",
        "7",
        "-7",
        "3",
        "2.5",
        "-2.5",
        "0.0",
        "1e308",
        "-1e308",
        "9223372036854775807",
        "-9223372036854775808",
        "9223372036854775808",
        "NULL",
        "'12'",
        "' 12 '",
        "'1.5'",
        "'1e3'",
        "'abc'",
        "'12abc'",
        "''",
        "x'31'",
        "x'6162'",
        "'日本é'",
    ]
}

#[test]
fn one_argument_functions_match_the_reference() {
    let dir = TempDir::new("function-one");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for name in ["typeof", "length"] {
        for x in operands() {
            queries.push(format!("SELECT {name}({x})"));
        }
    }
    // The smallest integer has no positive form: `abs` of it is an error,
    // which `errors_match_the_reference` checks.
    for x in operands()
        .into_iter()
        .filter(|x| *x != "-9223372036854775808")
    {
        queries.push(format!("SELECT abs({x})"));
    }
    assert_eq!(same_all(&db, &queries), 3 * operands().len() - 1);
}

#[test]
fn two_argument_functions_match_the_reference() {
    let dir = TempDir::new("function-two");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for name in ["coalesce", "ifnull", "nullif"] {
        for left in operands() {
            for right in operands() {
                queries.push(format!("SELECT {name}({left}, {right})"));
            }
        }
    }
    assert_eq!(
        same_all(&db, &queries),
        3 * operands().len() * operands().len()
    );
}

#[test]
fn iif_and_coalesce_with_more_arguments_match_the_reference() {
    let dir = TempDir::new("function-three");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for condition in operands() {
        queries.push(format!("SELECT iif({condition}, 'yes', 'no')"));
        queries.push(format!("SELECT iif({condition}, NULL, 2)"));
    }
    queries.push("SELECT coalesce(NULL, NULL, NULL, 4)".to_string());
    queries.push("SELECT coalesce(NULL, 'b', NULL, 4)".to_string());
    for sql in [
        "SELECT iif(1, 'a')",
        "SELECT iif(0, 'a')",
        "SELECT iif(NULL, 'a')",
        "SELECT iif(0, 1, 0, 2)",
        "SELECT iif(0, 1, 1, 2)",
        "SELECT iif(0, 1, 0, 2, 3)",
        "SELECT iif(0, 1, 1, 2, 3)",
        "SELECT iif(0, 1, 0, 2, 3, 4)",
    ] {
        queries.push(sql.to_string());
    }
    same_all(&db, &queries);
}

#[test]
fn errors_match_the_reference() {
    let dir = TempDir::new("function-errors");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    for sql in [
        "SELECT abs()",
        "SELECT ABS()",
        "SELECT Foo(1)",
        "SELECT abs(1, 2)",
        "SELECT ifnull(1)",
        "SELECT nullif(1)",
        "SELECT coalesce(1)",
        "SELECT abs(-9223372036854775808)",
        "SELECT typeof()",
        "SELECT length(1, 2)",
        "SELECT iif(1)",
        "SELECT iif()",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn functions_over_columns_and_aggregates_match_the_reference() {
    let twins = Twins::new(
        "function-write",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, i INTEGER, r REAL, tx TEXT, b BLOB, n NUMERIC); \
         INSERT INTO t VALUES (1, 10, 2.5, '7', x'31', '4'), (2, -3, 0.0, 'abc', NULL, 'x'), \
         (3, 9223372036854775807, -1.5, '', x'6162', 5), (4, NULL, 1e300, ' 4 ', 2.0, NULL);",
    );
    same(
        &twins.ours,
        &[
            "SELECT id, typeof(i), typeof(r), typeof(tx), typeof(b), typeof(n) FROM t ORDER BY id",
            "SELECT id, abs(i), abs(r), abs(tx), abs(b), abs(n) FROM t ORDER BY id",
            "SELECT id, length(tx), length(b), length(i), length(r) FROM t ORDER BY id",
            "SELECT id, coalesce(i, tx, 0), ifnull(n, r), nullif(tx, 'abc') FROM t ORDER BY id",
            "SELECT id, iif(i > 5, 'big', 'small') FROM t ORDER BY id",
            "SELECT abs(sum(i)) FROM t WHERE i < 100",
            "SELECT coalesce(max(i), 0) FROM t",
        ],
    );
    twins.compare(&["t"]);
}

/// The operands of the text functions: NULL, text (with spaces, a tab and
/// non-ASCII letters), a number and a blob.
fn text_operands() -> Vec<&'static str> {
    vec![
        "NULL",
        "''",
        "'abc'",
        "'  abc  '",
        "'\tabc'",
        "'aXbXc'",
        "'日本語é'",
        "12345",
        "1.5",
        "x'616263'",
    ]
}

#[test]
fn text_functions_match_the_reference() {
    let dir = TempDir::new("function-text");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let operands = text_operands();
    let mut queries = Vec::new();
    for name in ["upper", "lower", "trim", "ltrim", "rtrim"] {
        for x in &operands {
            queries.push(format!("SELECT {name}({x})"));
        }
    }
    for name in ["trim", "ltrim", "rtrim", "instr"] {
        for x in &operands {
            for y in &operands {
                queries.push(format!("SELECT {name}({x}, {y})"));
            }
        }
    }
    let small = ["NULL", "''", "'a'", "'aXbXc'", "'X'", "12345", "x'616263'"];
    for x in small {
        for from in small {
            for to in small {
                queries.push(format!("SELECT replace({x}, {from}, {to})"));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn substr_matches_the_reference_for_every_start_and_length() {
    let dir = TempDir::new("function-substr");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let values = ["-3", "-2", "-1", "0", "1", "2", "3", "100", "NULL"];
    let mut queries = Vec::new();
    for x in text_operands() {
        for start in values {
            queries.push(format!("SELECT substr({x}, {start})"));
            queries.push(format!("SELECT substring({x}, {start})"));
            for len in values {
                queries.push(format!("SELECT substr({x}, {start}, {len})"));
                queries.push(format!("SELECT substring({x}, {start}, {len})"));
            }
        }
    }
    queries.extend(
        [
            "SELECT substr('abc', 1.5)",
            "SELECT substr('abc', '2')",
            "SELECT substr('abc', 2.9, 1.9)",
            "SELECT substr(x'616263', 2)",
        ]
        .map(String::from),
    );
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn text_function_errors_match_the_reference() {
    let dir = TempDir::new("function-text-errors");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    for sql in [
        "SELECT upper()",
        "SELECT upper(1, 2)",
        "SELECT lower()",
        "SELECT substr(1)",
        "SELECT substr(1,2,3,4)",
        "SELECT substring()",
        "SELECT trim()",
        "SELECT ltrim(1,2,3)",
        "SELECT rtrim()",
        "SELECT replace(1,2)",
        "SELECT replace(1,2,3,4)",
        "SELECT instr(1)",
        "SELECT instr(1,2,3)",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn text_functions_over_columns_match_the_reference() {
    let twins = Twins::new(
        "function-text-write",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, tx TEXT, b BLOB, i INTEGER); \
         INSERT INTO t VALUES (1, '  Abc é ', x'6162', 7), (2, NULL, NULL, NULL), (3, '', x'', 0);",
    );
    same(
        &twins.ours,
        &[
            "SELECT id, upper(tx), lower(tx), substr(tx, 2, 3), trim(tx), ltrim(tx), rtrim(tx), \
             replace(tx, 'b', 'X'), instr(tx, 'b'), substr(b, 1, 1), instr(b, x'62'), \
             substr(i, 1, 1) FROM t ORDER BY id",
            "SELECT id FROM t WHERE upper(tx) = 'ABC' ORDER BY id",
        ],
    );
    twins.compare(&["t"]);
}

#[test]
fn hex_quote_unicode_zeroblob_match_the_reference() {
    let dir = TempDir::new("function-new-one");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    for name in ["hex", "quote", "unicode"] {
        for x in operands() {
            queries.push(format!("SELECT {name}({x})"));
        }
    }
    // Only small sizes: zeroblob of a big number makes a big blob.
    for x in [
        "NULL",
        "0",
        "1",
        "-1",
        "7",
        "3",
        "2.5",
        "'12'",
        "'abc'",
        "''",
        "x'33'",
        "x''",
        "'日本é'",
    ] {
        queries.push(format!("SELECT zeroblob({x})"));
        queries.push(format!("SELECT quote(zeroblob({x}))"));
    }
    for sql in [
        "SELECT quote(0.1)",
        "SELECT quote(1e100)",
        "SELECT quote(-0.0)",
        "SELECT quote(1.0)",
        "SELECT quote(1e15)",
        "SELECT quote(1e-5)",
        "SELECT quote(123456789.123456789)",
        "SELECT quote('it''s')",
        "SELECT quote(x'00ff')",
    ] {
        queries.push(sql.to_string());
    }
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn round_matches_the_reference() {
    let dir = TempDir::new("function-round");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = Vec::new();
    let values = [
        "0.5",
        "1.5",
        "2.5",
        "2.675",
        "0.125",
        "1.005",
        "-0.5",
        "-2.5",
        "1e15",
        "1e300",
        "NULL",
        "'3.7'",
        "'abc'",
        "x'31'",
        "7",
        "'日本é'",
    ];
    for x in values {
        queries.push(format!("SELECT round({x})"));
        queries.push(format!("SELECT round({x}, NULL)"));
        for n in -1..=31 {
            queries.push(format!("SELECT round({x}, {n})"));
        }
    }
    for sql in ["SELECT round(2.5, '日本é')", "SELECT round(2.567, x'32')"] {
        queries.push(sql.to_string());
    }
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn char_matches_the_reference() {
    let dir = TempDir::new("function-char");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    let mut queries = vec!["SELECT char()".to_string()];
    for n in [
        "0",
        "65",
        "233",
        "1114111",
        "1114112",
        "-1",
        "NULL",
        "1.5",
        "'66'",
        "'abc'",
        "x'41'",
        "x'3635'",
        "x''",
        "'日本é'",
    ] {
        // A text with a NUL byte cannot be read back from the output of the
        // reference program, so each case goes through `hex` as well.
        queries.push(format!("SELECT hex(char({n}))"));
    }
    for n in ["65", "233", "1114111", "1114112", "-1", "'66'"] {
        queries.push(format!("SELECT char({n})"));
    }
    for sql in [
        "SELECT hex(char(72, 105))",
        "SELECT hex(char(65, NULL, 66))",
        "SELECT hex(char(65, x'3636', 'é'))",
        "SELECT hex(char('日本é'))",
    ] {
        queries.push(sql.to_string());
    }
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn min_and_max_with_many_arguments_match_the_reference() {
    let dir = TempDir::new("function-minmax");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    // `1.0` equals `1`: the result type of a tie tells the order of the
    // arguments, so both orders are in the list.
    let values = [
        "NULL",
        "1",
        "1.0",
        "2.5",
        "-1",
        "'a'",
        "'B'",
        "''",
        "x'00'",
        "x'ff'",
        "'10'",
        "9223372036854775807",
        "'日本é'",
        "'é'",
    ];
    let mut queries = Vec::new();
    for x in values {
        for y in values {
            queries.push(format!("SELECT min({x}, {y})"));
            queries.push(format!("SELECT max({x}, {y})"));
            for z in values {
                queries.push(format!("SELECT min({x}, {y}, {z})"));
                queries.push(format!("SELECT max({x}, {y}, {z})"));
            }
        }
    }
    assert_eq!(same_all(&db, &queries), queries.len());
}

#[test]
fn new_function_errors_match_the_reference() {
    let dir = TempDir::new("function-new-errors");
    let db = dir.file("a.db");
    reference::exec(&db, "CREATE TABLE z(a)").unwrap();
    for sql in [
        "SELECT hex()",
        "SELECT hex(1, 2)",
        "SELECT quote()",
        "SELECT quote(1, 2)",
        "SELECT round()",
        "SELECT round(1, 2, 3)",
        "SELECT unicode()",
        "SELECT unicode(1, 2)",
        "SELECT zeroblob()",
        "SELECT zeroblob(1, 2)",
        "SELECT min()",
        "SELECT max()",
    ] {
        same_error(&db, sql);
    }
}

#[test]
fn new_functions_over_columns_match_the_reference() {
    let twins = Twins::new(
        "function-new-write",
        "CREATE TABLE t(id INTEGER PRIMARY KEY, tx TEXT, b BLOB, r REAL, i INTEGER); \
         INSERT INTO t VALUES (1, 'Abc é', x'6162', 2.675, 7), (2, NULL, NULL, NULL, NULL), \
         (3, '', x'', -0.5, 0);",
    );
    same(
        &twins.ours,
        &[
            "SELECT id, hex(tx), hex(b), quote(tx), quote(b), quote(r), round(r, 2), \
             unicode(tx), hex(char(i)), zeroblob(i), min(i, id), max(r, i, id) FROM t ORDER BY id",
            "SELECT min(i), max(i) FROM t",
            "SELECT id FROM t WHERE min(i, id) = 0 ORDER BY id",
        ],
    );
    twins.compare(&["t"]);
}
