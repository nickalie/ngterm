// ngterm's own fix over upstream's text.js, which it runs after. WebKit holds a press back while the page handles an
// earlier pointer move, but not the app's call or, on macOS, a key, so a click can reach a busy page after one of them
// opened the find box. A press from before the input that opened the find box or a diff page's file list leaves that
// field the keyboard, and its click does not act on the two fields' own controls.
(() => {
  const controls = '.ngterm-search, .ngterm-files, .ngterm-files-menu';
  const inField = () => document.activeElement?.localName === 'input';
  let openedAt = 0;
  let pressedAt = 0;
  const late = () => inField() && pressedAt <= openedAt;

  // a key typed outside a field can open one
  window.addEventListener('keydown', (event) => { if (!inField()) openedAt = event.timeStamp; }, true);
  const focusSearch = window.ngtermTextFocusSearch;
  window.ngtermTextFocusSearch = () => {
    // the app does not send the time of its chord, so the call counts from when the page runs it
    openedAt = performance.now();
    focusSearch();
  };

  window.addEventListener('mousedown', (event) => {
    pressedAt = event.timeStamp;
    if (late()) event.preventDefault();
  }, true);
  window.addEventListener('click', (event) => {
    // a click from a script or an assistive tool is not from the last press, and its detail is 0
    if (event.detail > 0 && late() && event.target.closest(controls)) event.stopImmediatePropagation();
  }, true);
})();
