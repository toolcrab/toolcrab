// Selects from the start of the first text `from` to the end of the first text `to` after it,
// focusing as a press there would, then fetches `ready` to tell the test server. All from the URL
// hash: `#from=…&to=…&ready=…`, plus `back=1` to make it from its end to its start, as a drag
// upwards does, `after=1` to start it at the end of `from`, and `width=<px>` for the column's width.
addEventListener("load", () => {
  const spec = new URLSearchParams(location.hash.slice(1));
  const width = spec.get("width");
  if (width) document.querySelector("main").style.width = `${width}px`;
  const find = (needle, after) => {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let past = !after;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!past) {
        if (node === after.node) past = true; else continue;
      }
      const from = node === after?.node ? after.offset : 0;
      const at = node.data.indexOf(needle, from);
      if (at >= 0) return { node, offset: at, end: at + needle.length };
    }
    return null;
  };
  const start = find(spec.get("from"));
  if (start && spec.get("after")) start.offset = start.end;
  const end = start && find(spec.get("to"), start);
  if (start && end) {
    // As a press does: the nearest focusable ancestor of where it lands takes the focus.
    let node = start.node.parentElement;
    while (node && !(node.tabIndex >= 0 || node.hasAttribute("tabindex"))) node = node.parentElement;
    node?.focus({ preventScroll: true });
    start.node.parentElement.scrollIntoView();
    if (spec.get("back")) {
      getSelection().setBaseAndExtent(end.node, end.end, start.node, start.offset);
    } else {
      getSelection().setBaseAndExtent(start.node, start.offset, end.node, end.end);
    }
  }
  const ready = spec.get("ready");
  if (ready) fetch(ready, { mode: "no-cors" }).catch(() => {});
});
