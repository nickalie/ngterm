// ngterm's own addition over upstream's text.js. The app keymap sees a key before the page, and Ctrl-P can be an app
// chord: the script tells the app while a diff page's file list has the keyboard, so Ctrl-N and Ctrl-P go to the list.
(() => {
  const inList = (target) => target instanceof Element && target.matches('.ngterm-files-menu > input');
  const post = (open) => {
    try { window.webkit.messageHandlers.ngtermTextPage.postMessage({ fileList: open }); } catch (_) {}
  };
  document.addEventListener('focusin', (event) => { if (inList(event.target)) post(true); }, true);
  document.addEventListener('focusout', (event) => { if (inList(event.target)) post(false); }, true);
})();
