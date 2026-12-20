// A small history router: the current path as reactive state, and plain
// <a href="/..."> links handled without a page load.

class Router {
  path = $state(location.pathname);
  /** Asked before going to `to`; false keeps the user where they are. */
  guard: ((to: string) => boolean) | null = null;

  constructor() {
    addEventListener('popstate', () => (this.path = location.pathname));
    document.addEventListener('click', (e) => this.#click(e));
  }

  go(path: string, replace = false): void {
    if (path === this.path) return;
    if (this.guard && !this.guard(path)) return;
    if (replace) history.replaceState(null, '', path);
    else history.pushState(null, '', path);
    this.path = path;
    scrollTo(0, 0);
  }

  /** The path split into its parts: `/vms/win11` → `['vms', 'win11']`. */
  get parts(): string[] {
    return this.path.split('/').filter(Boolean).map(decodeURIComponent);
  }

  #click(e: MouseEvent): void {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    const a = (e.target as Element | null)?.closest('a');
    if (!a || a.target || a.hasAttribute('download')) return;
    const href = a.getAttribute('href');
    if (!href || !href.startsWith('/') || href.startsWith('//')) return;
    e.preventDefault();
    this.go(href);
  }
}

export const router = new Router();
