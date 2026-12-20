// Light or dark: follows the system unless the user picked one. The choice
// is kept in this browser only.

export type ThemeChoice = 'auto' | 'light' | 'dark';
const KEY = 'kiln-theme';

class Theme {
  choice = $state<ThemeChoice>(read());
  #system = $state(matchMedia('(prefers-color-scheme: dark)').matches);

  constructor() {
    matchMedia('(prefers-color-scheme: dark)').addEventListener('change', (e) => {
      this.#system = e.matches;
      this.#apply();
    });
    this.#apply();
  }

  get dark(): boolean {
    return this.choice === 'dark' || (this.choice === 'auto' && this.#system);
  }

  set(choice: ThemeChoice): void {
    this.choice = choice;
    try {
      localStorage.setItem(KEY, choice);
    } catch {
      // Private mode: the choice lasts until the page is closed.
    }
    this.#apply();
  }

  #apply(): void {
    document.documentElement.dataset.theme = this.dark ? 'dark' : 'light';
    // Carbon's themes: white (light) and g100 (dark).
    document.documentElement.setAttribute('theme', this.dark ? 'g100' : 'white');
  }
}

function read(): ThemeChoice {
  try {
    const v = localStorage.getItem(KEY);
    return v === 'light' || v === 'dark' ? v : 'auto';
  } catch {
    return 'auto';
  }
}

export const theme = new Theme();
