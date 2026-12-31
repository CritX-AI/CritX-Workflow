// Run before the style sheet. Offline replays never load this script.
{
  const root = document.documentElement;
  let mode = "system";
  try {
    const saved = localStorage.getItem("critx-review-theme");
    if (["dark", "light"].includes(saved)) mode = saved;
    const lens = localStorage.getItem("critx-review-lens");
    if (["ares", "hephaestus"].includes(lens)) root.dataset.context = lens;
  } catch {}
  root.dataset.appearance = mode;
  root.dataset.theme = mode === "system" ? (matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark") : mode;
}
