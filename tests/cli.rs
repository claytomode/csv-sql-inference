//! End-to-end tests of the command-line interface.

use std::fs;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn cmd() -> Command {
    Command::cargo_bin("csv-sql-inference").unwrap()
}

fn write(dir: &TempDir, name: &str, contents: &str) -> std::path::PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, contents).unwrap();
    path
}

#[test]
fn generates_sql_from_file() {
    let dir = TempDir::new().unwrap();
    let path = write(
        &dir,
        "products.csv",
        "id,product_name,quantity,price,entry_date,last_updated\n\
         1,apple,10,0.50,2023-01-01,2024-05-01 10:00:00\n\
         2,banana,,1.20,2023-01-02,2024-05-02 11:30:15\n\
         3,orange,5,0.75,invalid-date,2024-05-03 09:00:00\n\
         4,grape,20000000000,0.05,2023-03-10,2024-05-04 14:20:05\n",
    );
    cmd().arg(&path).assert().success().stdout(
        "CREATE TABLE \"products\" (\n  \
           \"id\" INTEGER NOT NULL,\n  \
           \"product_name\" VARCHAR(6) NOT NULL,\n  \
           \"quantity\" BIGINT,\n  \
           \"price\" DECIMAL(3,2) NOT NULL,\n  \
           \"entry_date\" VARCHAR(12) NOT NULL,\n  \
           \"last_updated\" DATETIME NOT NULL\n);\n",
    );
}

#[test]
fn reads_stdin_with_dialect_and_table_name() {
    cmd()
        .args(["-", "--dialect", "postgres", "--table-name", "events"])
        .write_stdin("at,score\n2024-01-01T00:00:00,1.5\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("CREATE TABLE \"events\""))
        .stdout(predicate::str::contains("\"at\" TIMESTAMP NOT NULL"))
        .stdout(predicate::str::contains("\"score\" NUMERIC(2,1) NOT NULL"));
}

#[test]
fn tsv_extension_uses_tab_delimiter() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "data.tsv", "a\tb\n1\thello, world\n");
    cmd()
        .arg(&path)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"b\" CHAR(12) NOT NULL"));
}

#[test]
fn float_flag_disables_decimal() {
    cmd()
        .args(["-", "--float", "--dialect", "postgres"])
        .write_stdin("price\n19.99\n5\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "\"price\" DOUBLE PRECISION NOT NULL",
        ));
}

#[test]
fn smart_mode_adds_headroom() {
    cmd()
        .args(["-", "--mode", "smart", "--dialect", "postgres"])
        .write_stdin("code,price,flag\nUS,19.99,1\nDE,5,0\n")
        .assert()
        .success()
        .stdout(
            "CREATE TABLE \"my_table\" (\n  \
               \"code\" VARCHAR(16),\n  \
               \"price\" NUMERIC(18,2),\n  \
               \"flag\" INTEGER\n);\n",
        );
}

#[test]
fn custom_null_values() {
    cmd()
        .args(["-", "--null", "NULL", "--null", "NA"])
        .write_stdin("n\n42\nNULL\nNA\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"n\" INTEGER\n"));
}

#[test]
fn python_output_with_existing_pk() {
    let dir = TempDir::new().unwrap();
    let path = write(&dir, "order_items.csv", "OrderID,Note\n1,x\n2,\n");
    cmd()
        .arg(&path)
        .args(["--format", "python", "--pk-column", "OrderID"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "class OrderItems(SQLModel, table=True):",
        ))
        .stdout(predicate::str::contains(
            r#"order_id: int = Field(primary_key=True, sa_column_kwargs={"name": "OrderID"})"#,
        ));
}

#[test]
fn legacy_python_flag_still_works() {
    cmd()
        .args(["-", "--python", "--pk-create", "id"])
        .write_stdin("name\nx\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "id: int = Field(primary_key=True)",
        ));
}

#[test]
fn writes_output_file() {
    let dir = TempDir::new().unwrap();
    let input = write(&dir, "t.csv", "a\n1\n");
    let output = dir.path().join("out.sql");
    cmd()
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .assert()
        .success()
        .stdout("");
    assert!(
        fs::read_to_string(output)
            .unwrap()
            .starts_with("CREATE TABLE \"t\"")
    );
}

#[test]
fn missing_file_fails_with_message() {
    cmd()
        .arg("does-not-exist.csv")
        .assert()
        .failure()
        .stderr(predicate::str::starts_with(
            "error: failed to open does-not-exist.csv",
        ));
}

#[test]
fn malformed_csv_fails_with_position() {
    cmd()
        .arg("-")
        .write_stdin("a,b\n1,2\n3\n")
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid CSV"))
        .stderr(predicate::str::contains("line: 3"));
}

#[test]
fn empty_input_fails() {
    cmd()
        .arg("-")
        .write_stdin("")
        .assert()
        .failure()
        .stderr(predicate::str::contains("CSV input is empty"));
}

#[test]
fn unknown_pk_column_fails() {
    cmd()
        .args(["-", "--format", "python", "--pk-column", "nope"])
        .write_stdin("a\n1\n")
        .assert()
        .failure()
        .stderr(predicate::str::contains("\"nope\" was not found"));
}

#[test]
fn sql_primary_key_options() {
    cmd()
        .args(["-", "--pk-column", "a"])
        .write_stdin("a\n1\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("  PRIMARY KEY (\"a\")\n"));
    cmd()
        .args(["-", "--pk-create", "row_id", "--dialect", "sqlite"])
        .write_stdin("a\n1\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "\"row_id\" INTEGER PRIMARY KEY AUTOINCREMENT",
        ));
}

#[test]
fn auto_primary_key() {
    cmd()
        .args(["-", "--pk-column", "auto"])
        .write_stdin("name,OrderID\nx,1\ny,2\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("PRIMARY KEY (\"OrderID\")"))
        .stderr(predicate::str::contains(
            "using \"OrderID\" as the primary key",
        ));
    cmd()
        .args(["-", "--pk-column", "auto", "--format", "python"])
        .write_stdin("v\n1\n1\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("# TODO"))
        .stderr(predicate::str::contains("no column is unique"));
}

#[test]
fn sample_data_snapshot() {
    cmd()
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/sample_data.csv"))
        .assert()
        .success()
        .stdout(
            "CREATE TABLE \"sample_data\" (\n  \
               \"TransactionID\" INTEGER NOT NULL,\n  \
               \"ProductName\" VARCHAR(9) NOT NULL,\n  \
               \"Quantity\" BIGINT,\n  \
               \"UnitPrice\" DECIMAL(6,2) NOT NULL,\n  \
               \"OrderDate\" VARCHAR(12) NOT NULL,\n  \
               \"ShipTimestamp\" DATETIME,\n  \
               \"Notes\" VARCHAR(16),\n  \
               \"IsPriority\" BOOLEAN\n);\n",
        );
}

#[test]
fn max_rows_samples_and_warns() {
    cmd()
        .args(["-", "--max-rows", "2"])
        .write_stdin("n\n1\n2\nnot a number\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"n\" INTEGER NOT NULL"))
        .stderr(predicate::str::contains("first 2 rows only"));
}
