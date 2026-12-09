// A plan speaks in screen points. The canvas speaks in device pixels measured
// from this window's own top-left corner, and that corner is not the screen's:
// macOS clamps a normal window below the menu bar, and a second display starts
// somewhere else entirely. So the transform carries the window origin instead of
// a constant being added to every coordinate.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.overlayCoords = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  function overlayTransform(dpr, originX, originY) {
    return { a: dpr, b: 0, c: 0, d: dpr, e: -originX * dpr, f: -originY * dpr };
  }

  // A plan can carry strokes for a display this window does not cover. Drawing
  // them anyway puts a pointer on the wrong screen, or off the canvas where it is
  // invisible — and both look the same as "the app did nothing".
  //
  // `pad` is the slack a stroke's control points may fall outside before the whole
  // stroke is dropped: a line that starts just off-screen still has a visible half.
  function inWindow(point, origin, sizePt, pad) {
    const slack = pad || 0;
    return (
      point.x >= origin.x - slack &&
      point.x <= origin.x + sizePt.width + slack &&
      point.y >= origin.y - slack &&
      point.y <= origin.y + sizePt.height + slack
    );
  }

  return { overlayTransform, inWindow };
});
