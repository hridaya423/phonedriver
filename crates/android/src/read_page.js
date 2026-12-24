(() => {
  const FIELDS = 'input,select,textarea,[contenteditable=""],[contenteditable=true],[role=textbox],[role=switch],[role=checkbox],[role=radio],[role=slider],[role=spinbutton],[role=combobox]';
  const BUTTONS = 'button,summary,[role=button],[role=tab],[role=menuitem],[role=option],input[type=button],input[type=submit],input[type=reset],input[type=image]';
  const CHOICES = 12, LONG = 300;
  const out = [], told = new Set();
  let last = '', linked = false;
  const tidy = t => (t || '').replace(/\s+/g, ' ').trim();
  const kids = e => e.shadowRoot ? e.shadowRoot.childNodes
    : e.localName === 'slot' && e.assignedNodes().length ? e.assignedNodes() : e.childNodes;
  const style = e => getComputedStyle(e);
  const gone = e => /^(script|style|noscript|template|head)$/.test(e.localName) || style(e).display === 'none'
    || style(e).display !== 'contents' && e.checkVisibility && !e.checkVisibility();
  const words = e => [...kids(e)].map(n => n.nodeType === 3 ? n.data
    : n.nodeType !== 1 || gone(n) || n.matches(FIELDS) ? ' '
    : style(n).display.startsWith('inline') ? words(n) : ` ${words(n)} `).join('');
  const pictures = e => [...e.querySelectorAll('img[alt],svg title,[role=img][aria-label]')]
    .map(p => p.getAttribute('aria-label') || p.alt || p.textContent).join(' ');
  const given = e => tidy((e.getAttribute('aria-labelledby') || '').split(/\s+/)
    .map(id => id && e.getRootNode().getElementById?.(id)?.textContent || '').join(' ')) || tidy(e.getAttribute('aria-label'));
  const named = e => given(e) || tidy([...e.labels || []].map(words).join(' '))
    || (e.matches('input[type=button],input[type=submit],input[type=reset]') ? tidy(e.value) || e.type : '')
    || (e.matches(FIELDS) && !e.matches('[role=switch],[role=checkbox],[role=radio]') ? '' : tidy(words(e)))
    || tidy(e.alt) || tidy(pictures(e)) || tidy(e.title) || tidy(e.placeholder);
  const short = t => t.length > LONG ? `${t.slice(0, LONG)}…` : t;
  const said = t => short((t || '').trim().replace(/\n/g, '\\n'));
  const listed = all => all.length > CHOICES ? `${all.slice(0, 3).join(' | ')} | … | ${all.at(-1)}, ${all.length} in all` : all.join(' | ');
  const field = e => {
    const role = e.getAttribute('role'), type = e.localName === 'input' ? e.type : '';
    let value, more = '';
    if (type === 'checkbox' || type === 'radio') value = e.indeterminate ? 'partly' : e.checked ? 'on' : 'off';
    else if (/^(switch|checkbox|radio)$/.test(role)) value = { true: 'on', mixed: 'partly' }[e.getAttribute('aria-checked')] || 'off';
    else if (type === 'password') value = e.value ? '(filled in, not shown)' : '';
    else if (e.localName === 'select') {
      value = [...e.selectedOptions].map(o => tidy(o.label)).join(', ');
      more = `; choices: ${listed([...e.options].filter(o => !o.disabled).map(o => tidy(o.label)))}`;
    } else {
      value = 'value' in e ? said(e.value) : e.getAttribute('aria-valuetext') || e.getAttribute('aria-valuenow') || said(e.innerText);
      const low = e.min || e.getAttribute('aria-valuemin'), high = e.max || e.getAttribute('aria-valuemax');
      if (low || high) more = `; ${low || '…'} to ${high || '…'}`;
      else if (e.list?.options.length) more = `; suggests: ${listed([...e.list.options].map(o => tidy(o.label || o.value)))}`;
      else if (!value && /^(date|time|datetime-local|month|week)$/.test(type)) more = `; ${type === 'datetime-local' ? 'date and time' : type}`;
      else if (!value && tidy(e.placeholder) && tidy(e.placeholder) !== named(e)) more = `; hint: ${tidy(e.placeholder)}`;
    }
    const state = e.matches(':disabled,[aria-disabled=true]') ? ' (disabled)' : e.readOnly ? ' (read only)' : '';
    return `[${named(e) || 'field with no name'} = ${value}${more}]${state}`;
  };
  const button = e => {
    const on = ['pressed', 'selected', 'checked'].some(a => e.getAttribute(`aria-${a}`) === 'true');
    const open = e.localName === 'summary' ? String(!!e.parentElement?.open) : e.getAttribute('aria-expanded');
    const state = [on && 'selected', open === 'true' && 'open', open === 'false' && 'closed', e.matches(':disabled,[aria-disabled=true]') && 'disabled'];
    const states = state.filter(s => s).join(', ');
    return `[${short(named(e) || 'button with no name')}]${states && ` (${states})`}`;
  };
  const control = text => {
    if (/\S$/.test(out.at(-1) || '')) out.push(' ');
    out.push(text, ' ');
  };
  const walk = n => {
    if (n.nodeType === 3) {
      const css = style(n.parentElement || n.getRootNode().host);
      if (css.visibility !== 'visible') return;
      const text = css.whiteSpace.startsWith('pre') ? n.data : n.data.replace(/\s+/g, ' ');
      out.push(css.textTransform === 'uppercase' ? text.toUpperCase() : css.textTransform === 'lowercase' ? text.toLowerCase() : text);
      return;
    }
    if (n.nodeType !== 1 || told.has(n)) return;
    const e = n, of = e.localName === 'label' && e.control?.matches(FIELDS) && e.control.type !== 'hidden' ? e.control : null;
    if (of && tidy(words(e)) && !gone(e)) {
      if (told.has(of)) return;
      told.add(of);
      out.push('\n');
      control(field(of));
      out.push('\n');
      return;
    }
    if (e.localName === 'br') { out.push('\n'); return; }
    if (gone(e)) return;
    const shown = style(e).display, block = !/^(inline|contents|ruby|table-cell)/.test(shown);
    if (block) out.push('\n');
    if (e.matches(BUTTONS) && !e.querySelector(`${FIELDS},${BUTTONS},a[href]`)) control(button(e));
    else if (e.matches(FIELDS) && e.type !== 'hidden') { told.add(e); control(field(e)); }
    else if (e.localName === 'iframe') { try { walk(e.contentDocument.body); } catch { out.push('[a page of another site inside this one]'); } }
    else if (e.matches('a[href],[onclick],[tabindex]') && !tidy(words(e)) && !e.querySelector(FIELDS)) { if (named(e)) control(`[${named(e)}]`); }
    else if (e.matches('img[alt],[role=img][aria-label]')) {
      const alt = given(e) || tidy(e.alt);
      const text = `(picture: ${alt})`;
      if (alt && last !== text && !tidy(e.parentElement?.parentElement?.textContent).includes(alt)) control(text);
      last = text;
    } else {
      const link = e.matches('a[href]');
      if (link && linked && /\S$/.test(out.at(-1) || '')) out.push(' ');
      for (const c of kids(e)) walk(c);
      linked = link;
    }
    if (shown === 'table-cell') out.push('\t');
    if (block) out.push('\n');
  };
  if (document.body) walk(document.body);
  return JSON.stringify({ title: document.title, url: location.href,
    text: out.join('').split('\n').map(l => l.replace(/ +/g, ' ').trim()).filter(l => l).join('\n') });
})()
