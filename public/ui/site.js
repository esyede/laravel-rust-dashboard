const themeRoot = document.documentElement;
const systemTheme = window.matchMedia('(prefers-color-scheme: dark)');

function applyDashboardPalette() {
    let theme = systemTheme.matches ? 'dark' : 'light';
    let accent = '';
    try {
        theme = localStorage.getItem('alte-theme') || theme;
        accent = localStorage.getItem('alte-accent') || '';
    } catch {
        // Storage can be disabled in the browser.
    }
    themeRoot.dataset.theme = theme;
    themeRoot.dataset.accent = accent;
}

applyDashboardPalette();
systemTheme.addEventListener('change', applyDashboardPalette);
window.addEventListener('pageshow', applyDashboardPalette);
window.addEventListener('storage', applyDashboardPalette);

const header = document.querySelector('.site-header');
const backToTop = document.querySelector('.site-back-top');

function updateScrollControls() {
    header.classList.toggle('site-header-scrolled', window.scrollY > 24);
    backToTop.hidden = window.scrollY < window.innerHeight;
}

window.addEventListener('scroll', updateScrollControls, { passive: true });
window.addEventListener('resize', updateScrollControls);
window.addEventListener('pageshow', updateScrollControls);
updateScrollControls();
