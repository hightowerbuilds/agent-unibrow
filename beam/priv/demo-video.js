// A real text track on the looping local video. Keep the last cue for polling.
const captions = player.addTextTrack('captions', 'English', 'en');
const cue = new VTTCue(1, 4, 'Aster Labs');
captions.addCue(cue);
captions.mode = 'showing';
function observeCue() {
  if (captions.activeCues?.[0] === cue) {
    window.trialCaption = [cue.text, cue.startTime];
  }
}
captions.addEventListener('cuechange', observeCue);
observeCue();
