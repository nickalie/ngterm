// ngterm's own fix over upstream's text.js, which it runs after. WebKit holds a press back while the page handles an
// earlier pointer move, but not a key, so a click followed by `/` can reach a busy page after the find box opened. A
// press from before the input that opened the find box or a diff page's file list leaves that field the keyboard, and
// its click does not act on the two fields' own controls.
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
    openedAt = performance.now();
    focusSearch();
  };

  window.addEventListener('mousedown', (event) => {
    pressedAt = event.timeStamp;
    if (late() && event.target !== document.activeElement) event.preventDefault();
  }, true);
  window.addEventListener('click', (event) => {
    // a click from the keyboard has no press, and its detail is 0
    if (event.detail > 0 && late() && event.target.closest(controls)) event.stopImmediatePropagation();
  }, true);
})();
