import type { JSX } from "solid-js"
import type { PhoneProps } from "./contract"
import { Account } from "./details/access"
import { Notifications, Privacy } from "./details/alerts"
import { Catalog } from "./details/catalog"
import { Changes } from "./details/changes"
import { Context } from "./details/context"
import { Control } from "./details/control"
import { Decisions } from "./details/decisions"
import { Evidence } from "./details/evidence"
import { Files } from "./details/files"
import { Documentation, Exit, Help } from "./details/guide"
import { Incidents } from "./details/incidents"
import { Integrations } from "./details/integrations"
import { Machines } from "./details/machines"
import { Meetings } from "./details/meetings"
import { Appearance, Binding, OfficeSettings, Settings, Shortcuts, Workspace } from "./details/preferences"
import { Reference } from "./details/reference"
import { Stop } from "./details/stop"
import { System } from "./details/system"
import { Team } from "./details/team"
import { Usage } from "./details/usage"
import { VoiceMenu, VoicePage, VoiceSettings } from "./details/voice"
import "./details/details.css"

export function PhoneDetails(props: PhoneProps): JSX.Element {
  switch (props.id) {
    case "team": case "tasks": case "swarm": case "office": case "subagents": case "agent":
    case "shells": case "shellarchive": case "shell": return <Team {...props}/>
    case "tool": case "answer": return <Evidence {...props}/>
    case "changes": case "diff": case "undo": case "restore": return <Changes {...props}/>
    case "files": case "artifacts": case "artifact": case "image": return <Files {...props}/>
    case "reviews": case "decisions": case "autonomy": case "approve": case "guard":
    case "question": case "form": case "settled": return <Decisions {...props}/>
    case "stop": return <Stop {...props}/>
    case "exit": case "farewell": return <Exit {...props}/>
    case "meet": case "live": case "meetmenu": case "source": case "link": case "transcript":
    case "notes": case "activity": case "speech": case "ask": case "end": case "recaps":
    case "recap": case "meetingactions": case "setmeet": return <Meetings {...props}/>
    case "voice": return <VoicePage {...props}/>
    case "voicemenu": return <VoiceMenu {...props}/>
    case "control": case "browser": case "chrome": case "setcontrol": return <Control {...props}/>
    case "usage": case "cost": case "quota": return <Usage {...props}/>
    case "incidents": case "incident": return <Incidents {...props}/>
    case "context": case "recall": case "memory": case "summary": return <Context {...props}/>
    case "models": case "variants": case "profile": case "providers": case "agents": case "skills":
    case "skill": case "sessionSkills": case "connect": case "plugins": case "setmodels": case "setagents": return <Catalog {...props}/>
    case "mcp": case "dots": case "threads": case "thread": case "setintegrations": return <Integrations {...props}/>
    case "monitor": case "system": case "status": case "debug": case "scrap": case "update": case "repair": case "setapp": return <System {...props}/>
    case "machines": case "remote": case "start": case "pair": case "setmachine": return <Machines {...props}/>
    case "account": case "signin": case "invite": case "code": case "setaccount": return <Account {...props}/>
    case "settings": return <Settings {...props}/>
    case "setappearance": case "themes": return <Appearance {...props}/>
    case "setworkspace": return <Workspace {...props}/>
    case "setnotifications": return <Notifications {...props}/>
    case "setshortcuts": return <Shortcuts {...props}/>
    case "setoffice": return <OfficeSettings {...props}/>
    case "setvoice": return <VoiceSettings {...props}/>
    case "setprivacy": return <Privacy {...props}/>
    case "binding": return <Binding {...props}/>
    case "help": return <Help {...props}/>
    case "docs": return <Documentation {...props}/>
    case "components": case "buttons": case "inputs": case "recovery": case "overlays":
    case "composers": case "motion": case "blocks": case "charts": return <Reference {...props}/>
    default: return null
  }
}
