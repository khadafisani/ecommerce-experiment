const themeToggle = document.querySelector("[data-theme-toggle]");
const root = document.documentElement;

function updateThemeToggle() {
  themeToggle.setAttribute("aria-checked", String(root.dataset.theme === "dark"));
}

updateThemeToggle();
themeToggle.hidden = false;
themeToggle.addEventListener("click", () => {
  const theme = root.dataset.theme === "dark" ? "light" : "dark";
  root.dataset.theme = theme;
  updateThemeToggle();
  try {
    localStorage.setItem("tosca-docs-theme", theme);
  } catch {
    // The toggle still works when the browser blocks storage.
  }
});

const copyStatus = document.querySelector("#copy-status");

if (navigator.clipboard?.writeText) {
  for (const button of document.querySelectorAll("[data-copy]")) {
    button.hidden = false;
    let resetLabel;
    button.addEventListener("click", async () => {
      const code = button.closest(".code-block").querySelector("code");
      try {
        await navigator.clipboard.writeText(code.textContent);
        copyStatus.textContent = "Code copied to the clipboard.";
        button.textContent = "Copied";
        clearTimeout(resetLabel);
        resetLabel = setTimeout(() => { button.textContent = "Copy"; }, 1800);
      } catch {
        const selection = window.getSelection();
        const range = document.createRange();
        range.selectNodeContents(code);
        selection.removeAllRanges();
        selection.addRange(range);
        copyStatus.textContent = "Code selected. Use your browser’s copy command.";
      }
    });
  }
}

const mobileMenu = document.querySelector(".mobile-menu");
mobileMenu.addEventListener("click", (event) => {
  if (event.target.closest('a[href^="#"]')) mobileMenu.open = false;
});
mobileMenu.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && mobileMenu.open) {
    mobileMenu.open = false;
    mobileMenu.querySelector("summary").focus();
  }
});

const sectionNav = document.querySelector("[data-section-nav]");
if (sectionNav) {
  const links = [...sectionNav.querySelectorAll("a")];
  const sections = links.map((link) => document.getElementById(link.hash.slice(1)));
  let scheduled = false;
  function updateSection() {
    const headerBottom = document.querySelector(".site-header").getBoundingClientRect().bottom;
    const inView = sections.findLastIndex((section) => section.getBoundingClientRect().top <= headerBottom + 32);
    const atBottom = Math.ceil(window.scrollY + window.innerHeight) >= document.documentElement.scrollHeight;
    const current = atBottom ? links.length - 1 : Math.max(0, inView);
    for (const [index, link] of links.entries()) {
      if (index === current) link.setAttribute("aria-current", "location");
      else link.removeAttribute("aria-current");
    }
    scheduled = false;
  }
  function scheduleUpdate() {
    if (!scheduled) {
      scheduled = true;
      requestAnimationFrame(updateSection);
    }
  }
  window.addEventListener("scroll", scheduleUpdate, { passive: true });
  window.addEventListener("resize", scheduleUpdate);
  updateSection();
}
