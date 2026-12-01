(() => {
  const hook = globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__;
  if (!hook || !hook.renderers || !hook.getFiberRoots) return JSON.stringify({ hook: false });
  const roots = [];
  for (const id of hook.renderers.keys()) for (const r of hook.getFiberRoots(id)) roots.push(r);
  const ui = globalThis.nativeFabricUIManager;
  const name = f => {
    const t = f.type;
    if (typeof t === 'string') return t;
    if (!t) return '';
    return t.displayName || t.name || (t.render && (t.render.displayName || t.render.name)) || (t.type && (t.type.displayName || t.type.name)) || '';
  };
  const urls = [], out = [], at = new Map(), owners = [];
  const todo = roots.map(r => [r.current, -1]);
  while (todo.length && out.length < 20000) {
    const [f, p] = todo.pop();
    if (!f) continue;
    const i = out.length;
    at.set(f, i);
    if (f.alternate) at.set(f.alternate, i);
    const props = f.memoizedProps || {};
    const row = { p, n: name(f) };
    const host = typeof f.type === 'string';
    if (host) row.h = 1;
    if (props.testID != null) row.t = String(props.testID);
    if (props.accessibilityLabel != null) row.a = String(props.accessibilityLabel);
    const kids = props.children;
    if (typeof kids === 'string' || typeof kids === 'number') row.x = String(kids);
    else if (Array.isArray(kids) && kids.length && kids.every(c => typeof c === 'string' || typeof c === 'number')) row.x = kids.join('');
    if (host && (row.x !== undefined || row.a !== undefined) && ui && f.stateNode && f.stateNode.node) {
      try { row.r = ui.getBoundingClientRect(f.stateNode.node, false); } catch (e) {}
    }
    const stack = f._debugStack;
    const frames = stack ? String(stack.stack || stack).split('\n').slice(1) : [];
    const m = frames[1] && frames[1].match(/([^\s()]+):(\d+):(\d+)\)?$/);
    if (m) {
      let u = urls.indexOf(m[1]);
      if (u < 0) u = urls.push(m[1]) - 1;
      row.s = [u, +m[2], +m[3]];
    }
    owners.push(f._debugOwner);
    out.push(row);
    if (f.sibling) todo.push([f.sibling, p]);
    if (f.child) todo.push([f.child, i]);
  }
  out.forEach((row, i) => { const o = owners[i]; if (o && at.has(o)) row.o = at.get(o); });
  return JSON.stringify({ hook: true, urls, f: out });
})()
