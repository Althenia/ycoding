export function ReviewCount(props: { readonly count: number; readonly onOpen: () => void }) {
  return <button type="button" class="top-bar__review" aria-label="Open Review" onClick={props.onOpen}><span class="top-bar__review-word">review </span>{props.count}</button>
}
