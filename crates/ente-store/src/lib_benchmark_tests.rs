use super::*;
#[test]
#[ignore = "manual paired eligibility-diff benchmark"]
fn collection_delta_cost_in_large_replica() -> Result<()> {
    let mut db = Store::memory()?;
    db.0.execute("INSERT INTO collections VALUES(1,'album','album','visible','{}')", [])?;
    db.0.execute_batch("WITH RECURSIVE ids(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM ids WHERE x<100000) INSERT INTO files(id,title,creation_time,kind,width,height,visibility) SELECT x,'x',x,'image',1,1,'visible' FROM ids; INSERT INTO memberships SELECT id,1,'{}' FROM files;")?;
    let rename = [(
        1,
        Some(Collection {
            id: 1,
            name: "renamed".into(),
            kind: "album".into(),
            visibility: "visible".into(),
            remote_json: "{}".into(),
        }),
    )];
    let start = std::time::Instant::now();
    for cursor in 1..=100 {
        db.apply_collections(&rename, &[], cursor)?;
    }
    eprintln!("100 collection renames / 100000 memberships: {:?}", start.elapsed());
    let change = FileChange {
        id: 1,
        file: Some(File {
            owner_id: 0,
            id: 1,
            title: "one".into(),
            creation_time: 1,
            kind: "image".into(),
            width: None,
            height: None,
            visibility: "hidden".into(),
        }),
        remote_json: "{}".into(),
    };
    let start = std::time::Instant::now();
    db.apply_files(1, &[change], &[], 101)?;
    eprintln!("1 file change / 100000 files: {:?}", start.elapsed());
    let archived = [(
        1,
        Some(Collection {
            id: 1,
            name: "renamed".into(),
            kind: "album".into(),
            visibility: "archived".into(),
            remote_json: "{}".into(),
        }),
    )];
    let start = std::time::Instant::now();
    let removed = db.apply_collections(&archived, &[], 102)?;
    eprintln!(
        "archive 100000 memberships: {:?} ({} reported ids)",
        start.elapsed(),
        removed.len()
    );
    assert!(removed.len() > 65_536, "over-cap stages must let the caller overflow");
    Ok(())
}
