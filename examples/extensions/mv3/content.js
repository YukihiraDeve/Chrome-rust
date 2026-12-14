// Content script d'exemple : s'exécute dans un monde isolé sur https://example.org/*.
(() => {
  const banner = document.createElement("div");
  banner.className = "imagine-example-banner";
  banner.textContent = "Extension d'exemple Imagine active";
  document.body.prepend(banner);
})();
