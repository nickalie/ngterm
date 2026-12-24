// ngterm's settings of the PDF viewer WPE WebKit shows a PDF page in (its own PDF.js, in the page's one frame): the
// document runs no script, and the viewer prints, saves and edits nothing. The viewer publishes its options right before
// it starts with them, and saved preferences would replace them. The viewer takes the page's keyboard, so its keys scroll before a click.
// An Esc closes the viewer's open dialog, menu or find bar, or the note the viewer itself closes, and goes no further: the
// viewer leaves most of them unhandled, and page-escape.js would close the page. That script drops a held Esc's repeats.
(() => {
  if (location.protocol !== 'webkit-pdfjs-viewer:') {
    new MutationObserver((_, observer) => {
      const viewer = document.querySelector('iframe');
      if (!viewer) return;
      observer.disconnect();
      viewer.addEventListener('load', () => viewer.focus());
    }).observe(document, { childList: true, subtree: true });
    return;
  }
  const name = 'PDFViewerApplicationOptions';
  Object.defineProperty(window, name, {
    configurable: true,
    set(options) {
      Object.defineProperty(window, name, { value: options, configurable: true, writable: true });
      options.set('disablePreferences', true);
      options.set('enableScripting', false);
      options.set('supportsPrinting', false);
      options.set('supportsDownloading', false);
      options.set('annotationEditorMode', -1);
      options.set('viewerCssTheme', NGTERM_VIEWER_THEME);
    },
  });
  const layer = ({ overlayManager, secondaryToolbar, findBar } = {}) => {
    if (overlayManager?.active) return overlayManager;
    if (secondaryToolbar?.isOpen) return secondaryToolbar;
    return findBar?.opened ? findBar : null;
  };
  const openNotes = () => document.querySelectorAll('.popupAnnotation:not([hidden])').length;
  let notes = 0;
  window.addEventListener('keydown', (event) => {
    notes = 0;
    if (event.key !== 'Escape' || event.repeat || event.ctrlKey || event.altKey || event.metaKey) return;
    const open = layer(window.PDFViewerApplication);
    if (!open) {
      notes = openNotes();
      return;
    }
    event.preventDefault();
    event.stopImmediatePropagation();
    open.close();
  }, true);
  window.addEventListener('keydown', (event) => {
    if (openNotes() < notes) event.preventDefault();
  });
})();
