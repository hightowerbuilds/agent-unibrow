(origin, at) => {
  if (location.origin !== origin) return null;
  const pressed = at ? document.elementFromPoint(at[0], at[1]) : document.activeElement;
  if (!pressed) return null;

  // Was it a button that could submit a form? Links, fields and empty
  // space aren't.
  const control = pressed.closest('a, button, input, select, textarea, label, summary');
  if (control) {
    const tag = control.tagName, type = (control.type || '').toLowerCase();
    if (['SELECT', 'TEXTAREA', 'LABEL', 'SUMMARY'].includes(tag)) return null;
    if (type === 'reset') return null;
    if (tag === 'INPUT' && at && !['submit', 'button', 'image'].includes(type)) return null;
    if (tag === 'A' && control.getAttribute('role') !== 'button' && !/^(#|javascript:|$)/i.test(control.getAttribute('href') || '')) return null;
  } else if (!at || !(pressed.closest('[role=button], [onclick]') || getComputedStyle(pressed).cursor === 'pointer')) {
    return null;
  }

  const shown = e => {
    const r = e.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility !== 'hidden' && !e.disabled;
  };
  const names = e => `${e.name} ${e.id} ${e.autocomplete}`;
  const form = control && control.form;
  const sameForm = e => !form || !e.form || e.form === form;
  // Card security codes and one-time codes also use password fields.
  const code = e => /cvc|cvv|csc|otp|one-time|\bcc-|card|security.?code/i.test(names(e)) || (e.maxLength > 0 && e.maxLength <= 4);
  const inputs = Array.from(document.querySelectorAll('input')).filter(sameForm);
  const fields = inputs.filter(e => e.type === 'password' && shown(e) && !code(e));
  const filled = fields.filter(e => e.value);

  // Signing up repeats the password; changing it asks for the old one first.
  let pw = filled.find(e => /new-password/i.test(e.autocomplete)) || null;
  if (!pw && filled.length > 2) pw = filled[1];
  if (!pw && filled.length === 2) pw = filled[0].value === filled[1].value ? filled[0] : filled[1];
  if (!pw) pw = filled[0] || null;
  // A password field left empty: nothing is being sent yet.
  if (!pw && fields.length) return null;

  const userLike = /user|login|e-?mail|account|phone/i;
  const text = e => ['text', 'email', 'tel', ''].includes(e.type) && e.value.trim() && !code(e);
  const scope = pw && pw.form ? inputs.filter(e => e.form === pw.form) : inputs;
  // Nearest first, counting back from the password.
  const before = scope.filter(e => text(e) && (!pw || fields[0].compareDocumentPosition(e) & Node.DOCUMENT_POSITION_PRECEDING)).reverse();
  const user =
    scope.find(e => /\b(username|email)\b/i.test(e.autocomplete) && text(e)) ||
    before.find(e => e.type === 'email' || userLike.test(names(e))) ||
    (pw ? before[0] : null);
  if (!pw && !(user && shown(user))) return null;
  return { user: user ? user.value : '', pass: pw ? pw.value : '', doc: performance.timeOrigin };
}
