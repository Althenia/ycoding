pub const KEY: &str = "core/chatgpt-connectors";
pub const REMOVED: &str = "ChatGPT connectors are no longer available.";
pub const MAX_CONNECTORS: usize = 40;
pub const MAX_BYTES: usize = 2048;

const OPEN: &str = "<chatgpt_connectors>\nThese apps are connected through the user's ChatGPT account and their tools are ordinary tools in `execute`. When a request or a link belongs to one of them (for example a docs.google.com link belongs to Google Drive), use that connector before webfetch or the browser, without waiting to be asked. Find its operations with `search`.";
const CLOSE: &str = "</chatgpt_connectors>";

pub fn render(connectors: &[(String, String)]) -> String {
    let mut text = OPEN.to_owned();
    for (slug, name) in connectors
        .iter()
        .filter(|(slug, _)| slug != "plugins")
        .take(MAX_CONNECTORS)
    {
        let name = name
            .chars()
            .filter(|character| !character.is_control() && !matches!(character, '<' | '>'))
            .take(64)
            .collect::<String>();
        let line = format!("\n- {name}: tools.chatgpt.{slug}");
        if text.len() + line.len() + CLOSE.len() + 1 > MAX_BYTES {
            break;
        }
        text.push_str(&line);
    }
    text.push('\n');
    text.push_str(CLOSE);
    text
}
