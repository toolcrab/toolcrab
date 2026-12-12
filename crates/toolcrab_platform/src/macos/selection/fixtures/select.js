// Selects from the start of the first text `from` to the end of the first text `to` after it
// (both from the URL hash, `#from=…&to=…`), then tells the test server it is ready.
addEventListener("load", () => {
  const spec = new URLSearchParams(location.hash.slice(1));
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
  const end = start && find(spec.get("to"), start);
  if (start && end && spec.get("mouse")) {
    start.node.parentElement.scrollIntoView();
    const at = (node, from, to) => {
      const range = document.createRange();
      range.setStart(node, from);
      range.setEnd(node, to);
      const box = range.getBoundingClientRect();
      const top = screenY + outerHeight - innerHeight;
      return [Math.round(screenX + box.left), Math.round(top + box.top + box.height / 2), Math.round(screenX + box.right)];
    };
    const [x0, y0] = at(start.node, start.offset, start.offset + 1);
    const [, y1, x1] = at(end.node, end.end - 1, end.end);
    const ready = spec.get("ready");
    if (ready) fetch(`${ready}?from=${x0 - 1},${y0}&to=${x1 + 1},${y1}`, { mode: "no-cors" }).catch(() => {});
    if (spec.get("mouse") !== "script") return;
  }
  if (start && end) {
    // As a press does: the nearest focusable ancestor of where it lands takes the focus.
    if (spec.get("press")) {
      let node = start.node.parentElement;
      while (node && !(node.tabIndex >= 0 || node.hasAttribute("tabindex"))) node = node.parentElement;
      node?.focus({ preventScroll: true });
    }
    start.node.parentElement.scrollIntoView();
    // `back`: made from its end to its start, as a drag upwards does.
    if (spec.get("back")) {
      getSelection().setBaseAndExtent(end.node, end.end, start.node, start.offset);
    } else {
      getSelection().setBaseAndExtent(start.node, start.offset, end.node, end.end);
    }
  }
  const ready = spec.get("ready");
  if (ready && !spec.get("mouse")) fetch(ready, { mode: "no-cors" }).catch(() => {});
});
