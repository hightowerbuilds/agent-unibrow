"""Headless smoke test. Synthetic attempts stay inside a disposable Chrome profile."""
from pathlib import Path
import shutil
import subprocess
import tempfile

from run_evals import ROOT

TEST = """<script>
function check(condition){if(!condition)throw Error('pilot check failed')}
check(!$('sheet').querySelector('form'))
for(let slot=0;slot<5;slot++){
  $('person').value=String(slot)
  render()
  $('consent').click()
  check($('sheet').querySelectorAll('form').length===5)
  for(let i=0;i<6;i++){
    const f=$('sheet').children[i].querySelector('form')
    check(f.querySelector('fieldset').disabled)
    f.querySelector('input').click()
    for(const k of fields)f.elements[k].value=10
    f.elements.attention.value=11
    f.elements.outcome.value=slot===0&&i<3?'miss':(slot===4&&i===5?'uncertain':'met')
    f.requestSubmit()
    check(!who().rows[i])
    f.elements.attention.value=6
    f.elements.attention.dispatchEvent(new Event('input',{bubbles:true}))
    f.requestSubmit()
    check(who().rows[i])
  }
}
check(!aggregate(read()).pilotTargetMet)
$('sheet').lastChild.querySelector('button').click()
const totals=aggregate(read())
check(totals.met===27&&totals.observed===30&&totals.pilotTargetMet&&totals.supervisionSeconds===180)
check(!JSON.stringify(totals).includes('rows'))
$('incident').click()
check(!aggregate(read()).pilotTargetMet&&read().paused)
window.confirm=()=>true
$('withdraw').click()
check(aggregate(read()).observed===24&&read().paused&&!who().consent)
check(!$('sheet').querySelector('form'))
check(document.documentElement.scrollWidth<=window.innerWidth)
document.body.dataset.verified="pilot"
</script>"""


def run():
    chrome = shutil.which("google-chrome-stable") or shutil.which("chromium")
    with tempfile.TemporaryDirectory() as tmp:
        folder=Path(tmp)
        page=folder/"test.html"
        page.write_text((ROOT/"docs/unibrow-pilot.html").read_text().replace("</body>",TEST+"</body>"))
        for width in (390,1280):
            result=subprocess.run([chrome,"--headless","--disable-gpu","--no-first-run",
                f"--window-size={width},900",f"--user-data-dir={folder/str(width)}",
                "--dump-dom", page.as_uri()],capture_output=True,text=True,timeout=40,check=True)
            if '<body data-verified="pilot">' not in result.stdout:
                raise RuntimeError(f"Pilot interaction test failed at {width}px")
            print("PASS", width, "consent, validation, repeat, review, target, safety stop, withdrawal")


if __name__=="__main__":
    run()
