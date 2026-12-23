// ngterm's own fix over upstream's text.js, which it runs after. A rebuilt page whose search field had the keyboard gives
// it back, with its selection, before the page counts as loaded. Upstream gives it back only after the app takes the
// page's ready report, and a key typed before that was lost or acted as a page shortcut.
(() => {
  const caret = document.getElementById('ngterm-page')?.dataset.caret;
  if (caret) window.ngtermTextRestoreSearch(...caret.split(',').map(Number));
})();
