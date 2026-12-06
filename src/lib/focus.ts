/** Svelte action: give the element focus as soon as it appears (so Escape works in dialogs). */
export function autofocus(node: HTMLElement) {
  node.focus();
}
