const legend = document.createElement('ul');
legend.setAttribute('aria-label', 'Chart legend');
legend.innerHTML = '<li>BASE · simulated data</li>';
document.querySelector('footer').after(legend);
window.trialSeries = () => [...legend.children].filter(row => row.dataset.symbol === 'AST').length;
window.addTrialSeries = () => {
  if (trialSeries() !== 0 || legend.children.length >= 2) return false;
  const item = document.createElement('li');
  item.dataset.symbol = 'AST';
  item.textContent = 'AST · Aster Labs · local video at 00:01';
  item.style.color = '#e7c282';
  legend.append(item);
  requestAnimationFrame(function drawSecond(time) {
    ctx.beginPath();
    for (let x = 0; x <= 960; x += 2) {
      const t = time / 1000 + (x - 960) / 80;
      ctx.lineTo(x, 290 + 80*Math.cos(t) + 32*Math.sin(4*t));
    }
    ctx.strokeStyle = '#e7c282';
    ctx.lineWidth = 4;
    ctx.stroke();
    requestAnimationFrame(drawSecond);
  });
  return true;
};
