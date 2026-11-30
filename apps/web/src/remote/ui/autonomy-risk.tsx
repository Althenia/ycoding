export function AutonomyRisk(props: { readonly reachable: boolean; readonly onCancel: () => void; readonly onAccept: () => void }) {
  return <div role="alert">
    <p>YOLO disables all blockers in the selected categories, including hard, catastrophic and destructive guardrails, permission blocks, and all questions, free-text and open questions. It pushes progression aggressively. You accept full responsibility for the consequences.</p>
    <button type="button" class="button button--secondary" ref={(element) => queueMicrotask(() => element.focus())} onClick={props.onCancel}>Cancel</button>
    <button type="button" class="button button--primary" disabled={!props.reachable} onClick={props.onAccept}>Accept risk & enable YOLO</button>
  </div>
}
