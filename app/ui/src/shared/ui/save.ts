/** Saves what is there under this name. */
export function save(href: string, name: string): void {
  const link = document.createElement("a");
  link.href = href;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
}

/** Saves a text as a file. */
export function saveText(text: string, name: string, type = "text/plain"): void {
  const href = URL.createObjectURL(new Blob([text], { type }));
  save(href, name);
  // Safari reads it only after a while.
  setTimeout(() => URL.revokeObjectURL(href), 60_000);
}
