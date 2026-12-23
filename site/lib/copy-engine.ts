const SHOWN = 4200;

export function mountCopy(root: HTMLElement): () => void {
  const timers = new Map<HTMLElement, number>();
  let shown = 0;
  const next = () => {
    const toast = root.querySelector<HTMLElement>(".paste");
    const say = root.querySelector<HTMLElement>("[data-paste]");
    if (!toast || !say) return;
    toast.dataset.on = "";
    say.textContent = say.dataset.paste!;
    clearTimeout(shown);
    shown = window.setTimeout(() => {
      delete toast.dataset.on;
      say.textContent = "";
    }, SHOWN);
  };
  const copy = (btn: HTMLElement, text: string) =>
    Promise.resolve()
      .then(() => navigator.clipboard.writeText(text))
      .then(() => {
        window.dispatchEvent(new CustomEvent("pd:copy", { detail: text }));
        const label = btn.querySelector<HTMLElement>("[data-label]") ?? btn;
        btn.dataset.was ??= label.textContent ?? "";
        btn.style.minWidth = `${btn.offsetWidth}px`;
        label.textContent = "Copied";
        btn.dataset.done = "";
        navigator.vibrate?.(8);
        if ("next" in btn.dataset) next();
        clearTimeout(timers.get(btn));
        timers.set(
          btn,
          window.setTimeout(() => {
            label.textContent = btn.dataset.was!;
            delete btn.dataset.done;
            btn.style.minWidth = "";
          }, 2500),
        );
      })
      .catch(() => {
        const area = document.createElement("textarea");
        area.value = text;
        area.readOnly = true;
        area.setAttribute("aria-label", "Select and copy");
        area.style.cssText = "display:block;width:100%;height:7em;font:14px/1.4 monospace";
        btn.after(area);
        area.focus();
        area.select();
        area.addEventListener("blur", () => area.remove(), { once: true });
      });
  const onClick = (e: MouseEvent) => {
    const btn = (e.target as HTMLElement).closest<HTMLElement>("[data-copy],[data-share]");
    if (!btn) return;
    const text = btn.dataset.share;
    if (text && navigator.share) navigator.share({ text }).catch(() => undefined);
    else copy(btn, text ?? btn.dataset.copy!);
  };
  // iOS Safari applies :active to a tapped element only when the page listens for touchstart.
  const press = () => {};
  root.addEventListener("click", onClick);
  root.addEventListener("touchstart", press, { passive: true });
  return () => {
    root.removeEventListener("click", onClick);
    root.removeEventListener("touchstart", press);
    timers.forEach((t) => clearTimeout(t));
    clearTimeout(shown);
  };
}
