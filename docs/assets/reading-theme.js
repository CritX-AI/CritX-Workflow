// Apply the tab's appearance before the parser reaches the manual's stylesheets.
const documentationReading = (() => {
  const root = document.documentElement;
  const key = "critx.documentation.reading.v1";
  const defaults = { theme: root.dataset.readingDefaultTheme === "light" ? "light" : "dark", spacing: "standard", focus: false, motion: true };
  const preferences = { ...defaults };
  try {
    const saved = JSON.parse(sessionStorage.getItem(key));
    if (saved && typeof saved === "object") {
      if (["system", "dark", "light"].includes(saved.theme)) preferences.theme = saved.theme;
      if (["standard", "relaxed"].includes(saved.spacing)) preferences.spacing = saved.spacing;
      for (const flag of ["focus", "motion"]) if (typeof saved[flag] === "boolean") preferences[flag] = saved[flag];
    }
  } catch { /* Reading does not require tab storage. */ }
  const scheme = window.matchMedia?.("(prefers-color-scheme: light)");
  const meta = document.querySelector('meta[name="color-scheme"]');
  const applyTheme = () => {
    const theme = preferences.theme === "system" ? (scheme?.matches ? "light" : "dark") : preferences.theme;
    root.dataset.theme = theme;
    root.classList.toggle("dark", theme === "dark");
    meta.content = theme;
  };
  applyTheme();
  return { key, defaults, preferences, scheme, applyTheme };
})();
