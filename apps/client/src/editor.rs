use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Component, Path, PathBuf},
};

pub fn zed_selection(directory: &Path) -> Result<Option<Value>, String> {
    let explicit = std::env::var_os("YCODING_ZED_DB").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let candidates = explicit
        .into_iter()
        .chain(home.into_iter().flat_map(|home| {
            [
                home.join("Library/Application Support/Zed/db/0-stable/db.sqlite"),
                home.join(".local/share/zed/db/0-stable/db.sqlite"),
            ]
        }));
    zed_selection_from(candidates, directory)
}

fn zed_selection_from(
    candidates: impl Iterator<Item = PathBuf>,
    directory: &Path,
) -> Result<Option<Value>, String> {
    let mut found = false;
    for path in candidates.filter(|path| path.is_file()) {
        found = true;
        if let Ok(result) = zed(&path, directory) {
            return Ok(result);
        }
    }
    if found {
        return Err("Zed selection is unavailable".into());
    }
    Ok(None)
}

pub(crate) fn workspace_score(parent: &str, directory: &Path) -> usize {
    let normalize = |path: &Path| -> Option<PathBuf> {
        if !path.is_absolute() {
            return None;
        }
        let mut root = PathBuf::from("/");
        for part in path.components() {
            match part {
                Component::Normal(part) => root.push(part),
                Component::ParentDir => {
                    root.pop();
                }
                _ => {}
            }
        }
        Some(root)
    };
    match (normalize(Path::new(parent)), normalize(directory)) {
        (Some(parent), Some(directory)) if directory.starts_with(&parent) => {
            parent.to_string_lossy().encode_utf16().count()
        }
        _ => 0,
    }
}

pub fn context(selection: &Value) -> Option<String> {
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

fn zed(path: &Path, cwd: &Path) -> Result<Option<Value>, String> {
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
        let parsed = serde_json::from_str::<Vec<Value>>(paths)
            .unwrap_or_else(|_| paths.lines().map(|p| json!(p)).collect());
        let score = parsed
            .iter()
            .filter_map(Value::as_str)
            .map(|path| workspace_score(path, cwd))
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
        return Ok(None);
    }
    let Some((id, path)) = id.zip(path) else {
        return Ok(None);
    };
    const BUFFER_LIMIT: u64 = 8 * 1024 * 1024;
    let text = match contents {
        Some(text) => text,
        None => {
            if !Path::new(&path).is_absolute() {
                return Err("Invalid Zed buffer path".into());
            }
            let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
            if !file.metadata().map_err(|e| e.to_string())?.is_file() {
                return Err("Invalid Zed buffer path".into());
            }
            let mut text = String::new();
            file.take(BUFFER_LIMIT + 1)
                .read_to_string(&mut text)
                .map_err(|e| e.to_string())?;
            text
        }
    };
    if text.len() as u64 > BUFFER_LIMIT || !Path::new(&path).is_absolute() {
        return Err("Zed buffer is unavailable".into());
    }
    let mut statement = db
        .prepare("select start, end from editor_selections where editor_id=?1 and workspace_id=?2 limit 1025")
        .map_err(|e| e.to_string())?;
    let mut ranges = statement
        .query_map([id, workspace], |row| {
            Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?))
        })
        .map_err(|e| e.to_string())?
        .map(|range| {
            let (a, b) = range.map_err(|e| e.to_string())?;
            let a = a
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("Invalid Zed selection")?;
            let b = b
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("Invalid Zed selection")?;
            Ok::<_, String>((a.min(b), a.max(b)))
        })
        .collect::<Result<Vec<_>, _>>()?;
    ranges.sort();
    if ranges.is_empty() {
        return Ok(None);
    }
    if ranges.len() > 1024 {
        return Err("Zed selection is unavailable".into());
    }
    if ranges
        .iter()
        .map(|&(a, b)| boundary(&text, b) - boundary(&text, a))
        .sum::<usize>()
        > 1024 * 1024
    {
        return Err("Zed selection is too large".into());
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
    fn absent_zed_is_not_a_draft_error_but_invalid_databases_are() {
        let project = Path::new("/project");
        assert_eq!(zed_selection_from(std::iter::empty(), project), Ok(None));
        assert!(
            zed_selection_from(
                std::iter::once(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")),
                project
            )
            .is_err()
        );
    }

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
        db.execute("UPDATE items SET kind='Terminal'", []).unwrap();
        assert_eq!(query(&db, Path::new("/project")).unwrap(), None);
        assert_eq!(
            context(&selection).unwrap(),
            "<system-reminder>Note: The user selected #2 from \"/project/a.rs\". ```😀```\n\n This may or may not be relevant to the current task.</system-reminder>\n"
        );
    }
}
