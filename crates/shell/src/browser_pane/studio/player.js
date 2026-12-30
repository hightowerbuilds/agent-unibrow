// Only the visible YouTube player. No stream URLs, downloads or hidden media.
async (action, id, token, start, seconds) => {
    const player = document.querySelector('#movie_player');
    const video = player?.querySelector('video.html5-main-video');
    const key = Symbol.for("unibrow.studio.take");
    if (!video || new URL(location.href).searchParams.get("v") !== id)
        return {error: "Open a loaded YouTube watch page."};
    const current = () => video[key] === token;
    if (action === "stop") {
        if (current()) {
            delete video[key];
            video.pause();
        }
        return;
    }
    const check = () => {
        if (!video.isConnected || !current() || player.classList.contains("ad-showing") ||
            player.classList.contains("ad-interrupting") || video.mediaKeys || video.error ||
            !Number.isFinite(video.duration) || video.playbackRate !== 1 ||
            player.classList.contains("ytp-live") || (player.getVideoData?.()?.video_id || id) !== id)
            return "Use an unprotected, loaded video at normal speed. Wait for any ad to finish.";
        if (start + seconds > video.duration) return "Choose an earlier or shorter excerpt.";
    };
    if (action === "start") {
        video[key] = token;
        const error = check();
        if (error) { delete video[key]; return {error}; }
        video.pause();
        video.scrollIntoView({block: "center", behavior: "instant"});
        video.currentTime = start;
        const deadline = performance.now() + 5000;
        while (current() && (video.seeking || video.readyState < 2) && performance.now() < deadline)
            await new Promise(resolve => setTimeout(resolve, 30));
        if (check() || video.seeking || Math.abs(video.currentTime - start) > 0.15)
            return {error: "The player could not seek to that time."};
        await video.play();
        // Give Chromium a paint after seeking before the native sampler starts.
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    }
    const error = check();
    if (error) return {error};
    const r = video.getBoundingClientRect();
    if (r.width < 120 || r.height < 68 || r.left < -1 || r.top < -1 ||
        r.bottom > innerHeight + 1 || r.right > innerWidth + 1 ||
        !player.contains(document.elementFromPoint(r.left + r.width/2, r.top + r.height/2)))
        return {error: "Make the entire YouTube player visible and dismiss overlays."};
    const time = video.currentTime - start;
    if (time >= seconds - 0.015) video.pause();
    if (video.seeking || (video.paused && time < seconds - 0.015))
        return {error: "Playback was interrupted."};
    const captions = [...player.querySelectorAll(".ytp-caption-segment")]
        .filter(el => el.getClientRects().length).map(el => el.innerText).join(" ").slice(0, 350);
    return {time, crop: [Math.max(0,r.left)/innerWidth, Math.max(0,r.top)/innerHeight,
        r.width/innerWidth, r.height/innerHeight], captions};
}
