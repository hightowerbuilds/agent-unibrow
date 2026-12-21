// Only the automated trial includes this script. A changed pixel at the origin
// identifies the exact input, even when an unrelated animation is painting.
const field = document.querySelector("input");
const pattern = document.querySelector("video") ? "a山" : "b海";
const marker = document.createElement("div");
marker.style.cssText = "position:fixed;left:0;top:0;width:12px;height:12px;z-index:5";
document.body.append(marker);
field.style.cssText = "position:fixed;left:16px;top:0;width:42%;margin:0;height:36px;z-index:4";
field.addEventListener("click", () => field.setSelectionRange(field.value.length, field.value.length));
window.inputCount = () => {
  const n = field.value.length;
  return field.value === pattern.repeat(Math.ceil(n/2)).slice(0,n) ? n : -1;
};
function mark(event) {
  const n = inputCount();
  if (!event.isComposing && n > 0) marker.style.background = `rgb(${n >> 8}, ${n & 255}, 173)`;
}
field.addEventListener("input", mark);
field.addEventListener("compositionend", mark);
