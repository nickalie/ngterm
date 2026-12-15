// ngterm's own fix over upstream's text.js. WebKit holds a press back while the page handles an earlier pointer move,
// but not a key, so a click followed by `/` can reach a busy page after the find box opened. Its press would take the
// keyboard from the box, and the typed keys would act on the page. A press no newer than the input that opened a field
// leaves the field the keyboard. The same holds for a diff page's file list.
(() => {
  let input = null;
  let openedAt = 0;
  const note = (event) => {
    input = event;
    setTimeout(() => { if (input === event) input = null; });
  };
  window.addEventListener('mousedown', (event) => {
    const field = document.activeElement;
    if (field?.localName === 'input' && event.target !== field && event.timeStamp <= openedAt) event.preventDefault();
  }, true);
  for (const kind of ['keydown', 'mousedown', 'click']) window.addEventListener(kind, note, true);
  // a field the app opens has no input event in the page
  document.addEventListener('focusin', () => { openedAt = input ? input.timeStamp : performance.now(); }, true);
})();
