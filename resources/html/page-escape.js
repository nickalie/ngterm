// ngterm's own addition over upstream: a viewer page reports the Esc its layers left unhandled, and the app closes the
// page (upstream's HtmlOverlayWebView.cancelOperation, #1110). A held Esc's repeats never reach the layers, so holding
// the key cannot clear the search and close the same page. On macOS ⌘. is the same cancel, as AppKit sends it.
(() => {
  const mac = /^Mac/.test(navigator.platform);
  const cancels = (event) =>
    (event.key === 'Escape' && !event.ctrlKey && !event.altKey && !event.metaKey) ||
    (mac && event.key === '.' && event.metaKey && !event.ctrlKey && !event.altKey && !event.shiftKey);
  window.addEventListener('keydown', (event) => {
    if (event.repeat && cancels(event)) {
      event.preventDefault();
      event.stopImmediatePropagation();
    }
  }, true);
  window.addEventListener('keydown', (event) => {
    if (event.defaultPrevented || !cancels(event)) return;
    try { window.webkit.messageHandlers.ngtermTextPage.postMessage({ escape: true }); } catch (_) {}
  });
})();
