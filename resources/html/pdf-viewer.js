// ngterm's settings of the PDF viewer WPE WebKit shows a PDF page in (its own PDF.js, in the page's one frame): the
// document runs no script, and the viewer prints, saves and edits nothing. The viewer publishes its options right before
// it starts with them, and saved preferences would replace them. The viewer takes the page's keyboard, so its keys scroll before a click.
// An Esc closes the viewer's open dialog, menu or find bar, or the note the viewer itself closes, and goes no further: the
// viewer leaves most of them unhandled, and page-escape.js would close the page. That script drops a held Esc's repeats.
// The page's zoom shrinks the viewer's CSS size, and a fit to that size would undo the zoom of the file: each fit reads the
// size at zoom 1. A file the viewer cannot read is told to the renderer's world, where the page's handler is.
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
  const fitAtActualSize = (viewer) => {
    const { container } = viewer;
    // the viewer reads this right before the container's width and then its height, only to compute a fit
    let fits = false;
    Object.defineProperty(viewer, 'removePageBorders', {
      get() {
        fits = true;
        return false;
      },
    });
    for (const [side, start, shown] of [
      ['clientWidth', 'offsetLeft', 'innerWidth'],
      ['clientHeight', 'offsetTop', 'innerHeight'],
    ]) {
      const { get } = Object.getOwnPropertyDescriptor(Element.prototype, side);
      Object.defineProperty(container, side, {
        get() {
          const size = get.call(container);
          if (!fits) return size;
          fits = side === 'clientWidth';
          // the toolbar and the sidebar before the container keep their CSS size at each zoom, and the container has a
          // least width, which a zoomed window can be under
          const before = container[start];
          return Math.min(before + size, window[shown]) * (outerWidth / innerWidth) - before;
        },
      });
    }
  };
  const started = ({ pdfViewer, eventBus }) => {
    fitAtActualSize(pdfViewer);
    eventBus.on('documenterror', ({ reason }) => {
      // a cancelled password prompt ends with the reason that opened it
      if (!['No password given', 'Incorrect Password'].includes(reason)) window.dispatchEvent(new Event('ngterm-pdf-unreadable'));
    });
  };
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
      const app = window.PDFViewerApplication;
      app.initializedPromise.then(() => started(app));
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
    notes = openNotes();
    if (event.key !== 'Escape' || event.repeat || event.ctrlKey || event.altKey || event.metaKey) return;
    const open = layer(window.PDFViewerApplication);
    if (!open) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    open.close();
  }, true);
  window.addEventListener('keydown', (event) => {
    if (openNotes() < notes) event.preventDefault();
  });
})();
