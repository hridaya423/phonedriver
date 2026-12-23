export function mountRail(el: HTMLElement): () => void {
  const nav = el.querySelector("nav")!;
  const here = nav.querySelector("[aria-current]");
  if (here) {
    const link = here.getBoundingClientRect();
    const box = nav.getBoundingClientRect();
    nav.scrollLeft += link.left - box.left - 20;
    if (link.bottom > box.bottom) nav.scrollTop += link.top - box.top - box.height / 3;
  }
  return () => {};
}

export function mountSections(nav: HTMLElement): () => void {
  const sections = Array.from(nav.querySelectorAll<HTMLAnchorElement>('a[href^="#"]'), (link) => ({
    link,
    heading: document.getElementById(link.hash.slice(1)),
  }));
  let current: HTMLAnchorElement | undefined;
  function update() {
    if (!nav.offsetWidth) return;
    const line = nav.getBoundingClientRect().top + 80;
    let active = sections[0]?.link;
    for (const { heading, link } of sections) {
      if (heading && heading.getBoundingClientRect().top <= line) active = link;
    }
    if (active === current) return;
    current?.removeAttribute("aria-current");
    current = active;
    if (!current) return;
    current.setAttribute("aria-current", "location");
    const item = current.getBoundingClientRect();
    const box = nav.getBoundingClientRect();
    if (item.left < box.left || item.right > box.right) nav.scrollLeft += item.left - box.left - 16;
    if (item.top < box.top || item.bottom > box.bottom) nav.scrollTop += item.top - box.top - 48;
  }
  update();
  window.addEventListener("scroll", update, { passive: true });
  window.addEventListener("resize", update);
  return () => {
    window.removeEventListener("scroll", update);
    window.removeEventListener("resize", update);
  };
}
