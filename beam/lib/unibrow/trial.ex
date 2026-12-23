defmodule Unibrow.Trial do
  @moduledoc """
  Single owner of the trial Port. Only one command can be outstanding.
  A timeout ends this run without replaying the command.
  """

  def run(executable, root, seconds, opts) do
    port = open(executable, root, opts)

    result =
      try do
        with_shell(port, root, seconds, opts)
      catch
        :throw, :texture_failed ->
          # Only reopen the disposable, fixed split. No command is retried.
          software = Path.expand("../debug/agent-unibrow", Path.dirname(executable))
          flags = [buffered: true, workload: opts[:workload], probe: opts[:probe]]
          fallback = open(software, root, flags)

          try do
            ready(fallback, "split")
            ready(fallback, "sample")
            %{renderer: "software", pending: "review", replayed: 0}
          after
            if Port.info(fallback), do: shutdown(fallback)
          end
      end

    case result do
      {:disconnected, started} ->
        {:ok, :demo, :review} = Unibrow.Recovery.restore(root)
        restored = open(executable, root, Keyword.delete(opts, :recovery))

        try do
          ready(restored, "split")
          ready(restored, "sample")
          Unibrow.Demo.restored(fn op -> request(restored, %{demo: op}) end)
          %{shell_ms: Unibrow.Recovery.elapsed(started, :shell), pending: "review"}
        after
          if Port.info(restored), do: shutdown(restored)
        end

      _ ->
        result
    end
  end

  defp open(executable, root, opts) do
    Port.open({:spawn_executable, executable}, [
      :binary,
      :exit_status,
      {:packet, 2},
      {:env, environment(root, opts)}
    ])
  end

  defp with_shell(port, root, seconds, opts) do
    probe = opts[:probe]
    recovery = Keyword.get(opts, :recovery, false)

    try do
      %{"video" => video, "chart" => chart} = ready(port, "split")
      first = ready(port, "sample")
      ids = if opts[:workload], do: first["tabs"], else: [video, chart]

      first =
        if probe do
          Process.sleep(2000)
          ready(port, "sample")
        else
          first
        end

      IO.puts("Split ready · video tab #{video} · chart tab #{chart}")

      if opts[:demo] do
        press = if probe, do: fn -> request(port, "input") end

        Unibrow.Demo.run(
          fn op -> request(port, %{demo: op}) end,
          seconds,
          press,
          if(recovery, do: root)
        )

        %{demo: "verified"}
      else
        measure(port, first, ids, opts, seconds)
      end
    rescue
      error ->
        if Port.info(port), do: shutdown(port)
        reraise error, __STACKTRACE__
    catch
      :throw, :texture_failed ->
        if Port.info(port), do: shutdown(port)
        throw(:texture_failed)
    else
      _ when recovery ->
        {:disconnected, Unibrow.Recovery.disconnect(port)}

      result ->
        shutdown(port)
        result
    end
  end

  defp measure(port, first, ids, opts, seconds) do
    probe = opts[:probe]
    started = System.monotonic_time(:millisecond)

    if probe, do: IO.puts(JSON.encode!(first))

    {last, latencies} =
      Enum.reduce(1..seconds, {first, []}, fn n, {previous, times} ->
        if probe, do: "sent" = request(port, "input")
        if opts[:resize_window] && n in [2, 7], do: "requested" = request(port, "resize")
        Process.sleep(max(0, started + n * 1000 - System.monotonic_time(:millisecond)))
        current = request(port, "sample")
        check!(ids, previous, current)

        if opts[:resize_window] && n in [2, 7] && current["viewport"] == previous["viewport"],
          do: raise("the compositor did not change the window size")

        if rem(n, 10) == 0, do: IO.puts("#{n} samples checked")

        times =
          if probe do
            IO.puts(JSON.encode!(current))
            [validate_input!(ids, current, n) | times]
          else
            times
          end

        {current, times}
      end)

    %{
      samples: seconds,
      p95_us: if(probe, do: p95(latencies)),
      panes:
        Enum.zip_with(first["meters"], last["meters"], fn a, b ->
          drawn = b["drawn"] - a["drawn"]
          missed = b["missed"] - a["missed"]
          %{drawn: drawn, missed: missed}
        end),
      elapsed_ms: System.monotonic_time(:millisecond) - started,
      video_frames: last["total"] - first["total"],
      dropped_video_frames: last["dropped"] - first["dropped"],
      chart_frames: last["chart_frames"] - first["chart_frames"]
    }
  end

  def p95(us), do: Enum.at(Enum.sort(us), div(95 * length(us) + 99, 100) - 1)

  @doc false
  def validate_input!(ids, current, n) do
    size = length(ids)
    pane = rem(n - 1, size)
    expected = for i <- 0..(size - 1), do: div(n + size - i - 1, size)

    if current["counts"] != expected or current["active"] != Enum.at(ids, pane) do
      raise "incorrect text or focus after input #{n}"
    end

    latency = Enum.at(current["meters"], pane)["latency_us"]
    unless is_integer(latency) and latency > 0, do: raise("no matching GPUI paint for input #{n}")
    latency
  end

  defp shutdown(port) do
    try do
      "stopping" = request(port, "stop")

      receive do
        {^port, {:exit_status, 0}} -> :ok
        {^port, {:exit_status, code}} -> raise "shell exited with status #{code}"
      after
        5000 -> raise "shell did not exit after stop"
      end
    after
      if Port.info(port), do: Port.close(port)
    end
  end

  defp environment(root, opts) do
    unset =
      for {"UNIBROW_" <> _ = key, _} <- System.get_env(), do: {String.to_charlist(key), false}

    unset ++
      [
        {~c"UNIBROW_DATA_DIR", String.to_charlist(root)},
        {~c"UNIBROW_APP_ID", ~c"agent-unibrow-beam"},
        {~c"UNIBROW_START_URL", ~c"about:blank"},
        {~c"UNIBROW_BEAM_TRIAL", ~c"1"},
        {~c"UNIBROW_WORKLOAD", if(opts[:workload], do: ~c"1", else: ~c"0")},
        {~c"UNIBROW_TEXTURE_TRIAL",
         cond do
           opts[:gpu] -> ~c"gpu"
           opts[:synthetic] -> ~c"synthetic"
           true -> false
         end},
        {~c"UNIBROW_TEXTURE_FAULT",
         if(opts[:fault], do: String.to_charlist(opts[:fault]), else: false)},
        {~c"UNIBROW_RESIZE_WINDOW", if(opts[:resize_window], do: ~c"1", else: ~c"0")},
        {~c"UNIBROW_TRIAL_RECOVERY", if(opts[:recovery], do: ~c"1", else: ~c"0")},
        {~c"UNIBROW_INPUT_PROBE", if(opts[:probe], do: ~c"1", else: ~c"0")},
        {~c"UNIBROW_LOCAL_DEMO", if(opts[:demo], do: ~c"1", else: ~c"0")},
        {~c"UNIBROW_BUFFER_PAINTS", if(opts[:buffered], do: ~c"1", else: ~c"0")}
      ]
  end

  defp ready(port, op, tries \\ 100)
  defp ready(_, op, 0), do: raise("timed out waiting for #{op}")

  defp ready(port, op, tries) do
    case request(port, op) do
      "waiting" ->
        Process.sleep(100)
        ready(port, op, tries - 1)

      result when is_map(result) ->
        result

      error
      when error in [
             "load_failed",
             "probe_failed",
             "split_lost",
             "open_failed",
             "unexpected_tabs",
             "split_failed"
           ] ->
        raise "shell could not complete #{op} (#{error})"

      _ ->
        raise "unexpected reply to #{op}"
    end
  end

  defp request(port, op) do
    id = System.unique_integer([:positive, :monotonic])
    packet = JSON.encode!(%{v: 1, id: id, op: op})
    if byte_size(packet) > 256, do: raise("oversized command")
    start = System.monotonic_time(:microsecond)
    if Port.info(port) == nil, do: raise("the browser process has exited")
    true = Port.command(port, packet)

    label =
      case op do
        %{demo: name} when is_binary(name) -> name
        %{demo: command} -> hd(Map.keys(command))
        name -> name
      end

    receive do
      {^port, {:data, packet}} ->
        result = decode!(packet, id)
        if result == "texture_failed", do: throw(:texture_failed)

        if System.get_env("UNIBROW_TRIAL_TRACE") == "1" do
          elapsed = System.monotonic_time(:microsecond) - start
          event = %{id: id, op: label, elapsed_us: elapsed}
          IO.puts(:stderr, JSON.encode!(Map.merge(event, trace_ids(result))))
        end

        result

      {^port, {:exit_status, code}} ->
        raise "shell exited during #{label} with status #{code}"
    after
      15_000 -> raise "no reply to #{label}"
    end
  end

  # Copy only the numeric tab bindings needed for offline replay.
  defp trace_ids(%{"snapshot" => %{"ids" => ids, "docs" => docs}})
       when is_list(ids) and is_list(docs) do
    if length(ids) == 3 and length(docs) == 3 and Enum.all?(ids ++ docs, &is_integer/1),
      do: %{tabs: ids, docs: docs},
      else: %{}
  end

  defp trace_ids(%{"closed" => id}) when is_integer(id), do: %{closed: id}
  defp trace_ids(_), do: %{}

  @doc false
  def decode!(packet, id) do
    case JSON.decode(packet) do
      {:ok, %{"v" => 1, "id" => ^id, "result" => result}} -> result
      _ -> raise "invalid or out-of-order shell reply"
    end
  end

  @doc false
  def check!([video, chart | _] = ids, before, current) do
    unless is_integer(video) and is_integer(chart) and length(ids) in [2, 3] and
             Enum.uniq(ids) == ids and
             valid?(before, ids) and valid?(current, ids) do
      raise "lost the expected split or received an invalid sample"
    end

    [v1, c1 | _] = before["images"]
    [v2, c2 | _] = current["images"]
    if v1 == v2 or c1 == c2, do: raise("a pane did not receive a new GPUI image")
    if current["chart_frames"] <= before["chart_frames"], do: raise("chart stopped")
    total = current["total"] - before["total"]
    dropped = current["dropped"] - before["dropped"]
    if dropped < 0 or total <= dropped, do: raise("video stopped or counters reset")
    :ok
  end

  defp valid?(
         %{
           "tabs" => tabs,
           "active" => active,
           "images" => images,
           "total" => total,
           "dropped" => drops,
           "chart_frames" => frames
         },
         ids
       ) do
    tabs == ids and active in ids and is_list(images) and length(images) == length(ids) and
      Enum.all?(images ++ [total, drops, frames], &(is_integer(&1) and &1 >= 0)) and
      drops <= total
  end

  defp valid?(_, _), do: false
end
