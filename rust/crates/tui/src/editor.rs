use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(crate) fn zed_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("YCODING_ZED_DB")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
    {
        return Some(path);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    [
        std::env::var_os("YCODING_ZED_DB").map(PathBuf::from),
        Some(home.join("Library/Application Support/Zed/db/0-stable/db.sqlite")),
        Some(home.join(".local/share/zed/db/0-stable/db.sqlite")),
    ]
    .into_iter()
    .flatten()
    .find(|path| path.is_file())
}

pub(crate) fn context(selection: &Value) -> Option<String> {
    let path = selection["filePath"].as_str()?;
    let ranges = selection["ranges"].as_array()?;
    let selected = ranges
        .iter()
        .filter(|range| range["selection"]["start"] != range["selection"]["end"])
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Some(format!(
            "<system-reminder>Note: The user opened the file \"{path}\". This may or may not be relevant to the current task.</system-reminder>\n"
        ));
    }
    let lines = selected
        .iter()
        .enumerate()
        .map(|(index, range)| {
            let start = range["selection"]["start"]["line"].as_u64().unwrap_or(1);
            let end = range["selection"]["end"]["line"].as_u64().unwrap_or(start);
            let label = if start == end {
                format!("#{start}")
            } else {
                format!("#{start}-{end}")
            };
            let number = if selected.len() > 1 {
                format!("Selection {}: ", index + 1)
            } else {
                String::new()
            };
            format!(
                "Note: The user selected {number}{label} from \"{path}\". ```{}```\n\n",
                range["text"].as_str().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(format!(
        "<system-reminder>{lines} This may or may not be relevant to the current task.</system-reminder>\n"
    ))
}

pub(crate) fn zed(path: &Path, cwd: &Path) -> Result<Option<Value>, String> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    query(&db, cwd)
}

fn query(db: &Connection, cwd: &Path) -> Result<Option<Value>, String> {
    let mut statement=db.prepare("select i.kind, e.item_id, i.workspace_id, w.paths, w.timestamp, e.buffer_path, e.contents from items i join panes p on p.pane_id=i.pane_id and p.workspace_id=i.workspace_id join workspaces w on w.workspace_id=i.workspace_id left join editors e on e.item_id=i.item_id and e.workspace_id=i.workspace_id where i.active=1 and p.active=1 order by w.timestamp desc").map_err(|e|e.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut selected = None;
    for row in rows {
        let row = row.map_err(|e| e.to_string())?;
        let paths = row.3.as_deref().unwrap_or("");
        let parsed = serde_json::from_str::<Vec<String>>(paths)
            .unwrap_or_else(|_| paths.lines().map(str::to_owned).collect());
        let score = parsed
            .iter()
            .filter(|path| cwd.starts_with(Path::new(path)))
            .map(String::len)
            .max()
            .unwrap_or_default();
        if score > 0 && selected.as_ref().is_none_or(|(old, _)| score > *old) {
            selected = Some((score, row));
        }
    }
    let Some((_, (kind, id, workspace, _, _, path, contents))) = selected else {
        return Ok(None);
    };
    if kind != "Editor" {
        return Err("Active Zed item is not an editor".into());
    }
    let Some((id, path)) = id.zip(path) else {
        return Ok(None);
    };
    let text = match contents {
        Some(text) => text,
        None => std::fs::read_to_string(&path).map_err(|e| e.to_string())?,
    };
    let mut statement = db
        .prepare("select start, end from editor_selections where editor_id=?1 and workspace_id=?2")
        .map_err(|e| e.to_string())?;
    let mut ranges = statement
        .query_map([id, workspace], |row| {
            Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter_map(|(a, b)| a.zip(b))
        .map(|(a, b)| (a.min(b).max(0) as usize, a.max(b).max(0) as usize))
        .collect::<Vec<_>>();
    ranges.sort();
    if ranges.is_empty() {
        return Err("Zed selection is unavailable".into());
    }
    let ranges=ranges.into_iter().map(|(start,end)|{
        let start=boundary(&text,start);let end=boundary(&text,end);
        json!({"text":&text[start..end],"selection":{"start":position(&text,start),"end":position(&text,end)}})
    }).collect::<Vec<_>>();
    Ok(Some(
        json!({"filePath":path,"source":"zed","ranges":ranges}),
    ))
}

fn boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset += 1;
    }
    offset
}
fn position(text: &str, offset: usize) -> Value {
    let prefix = &text[..offset];
    let line = prefix.bytes().filter(|b| *b == b'\n').count() + 1;
    let character = prefix
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .encode_utf16()
        .count()
        + 1;
    json!({"line":line,"character":character})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zed_reads_active_workspace_ranges_from_buffer() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("create table workspaces(workspace_id integer, paths text, timestamp text); create table panes(pane_id integer, workspace_id integer, active integer); create table items(pane_id integer, workspace_id integer, active integer, kind text, item_id integer); create table editors(item_id integer, workspace_id integer, buffer_path text, contents text); create table editor_selections(editor_id integer, workspace_id integer, start integer, end integer); insert into workspaces values(1,'[\"/project\"]','1'); insert into panes values(1,1,1); insert into items values(1,1,1,'Editor',2); insert into editors values(2,1,'/project/a.rs','hi\n😀abc'); insert into editor_selections values(2,1,3,7);").unwrap();
        let selection = query(&db, Path::new("/project/src")).unwrap().unwrap();
        assert_eq!(selection["ranges"][0]["text"], "😀");
        assert_eq!(
            selection["ranges"][0]["selection"]["start"],
            json!({"line":2,"character":1})
        );
        assert_eq!(
            selection["ranges"][0]["selection"]["end"],
            json!({"line":2,"character":3})
        );
        assert_eq!(query(&db, Path::new("/other")).unwrap(), None);
        assert_eq!(
            context(&selection).unwrap(),
            "<system-reminder>Note: The user selected #2 from \"/project/a.rs\". ```😀```\n\n This may or may not be relevant to the current task.</system-reminder>\n"
        );
    }
}
