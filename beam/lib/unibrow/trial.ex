defmodule Unibrow.Trial do
  @moduledoc """
  Single owner of the trial Port. Only one command can be outstanding.
  A timeout ends this run without replaying the command.
  """

  def run(executable, root, seconds) do
    port =
      Port.open({:spawn_executable, executable}, [
        :binary,
        :exit_status,
        {:packet, 2},
        {:env, environment(root)}
      ])

    try do
      %{"video" => video, "chart" => chart} = ready(port, "split")
      ids = [video, chart]
      first = ready(port, "sample")
      IO.puts("Split ready · video tab #{video} · chart tab #{chart}")

      started = System.monotonic_time(:millisecond)

      last =
        Enum.reduce(1..seconds, first, fn n, previous ->
          Process.sleep(1000)
          current = request(port, "sample")
          check!(ids, previous, current)
          if rem(n, 10) == 0, do: IO.puts("#{n} samples checked")
          current
        end)

      %{
        samples: seconds,
        elapsed_ms: System.monotonic_time(:millisecond) - started,
        video_frames: last["total"] - first["total"],
        dropped_video_frames: last["dropped"] - first["dropped"],
        chart_frames: last["chart_frames"] - first["chart_frames"]
      }
    rescue
      error ->
        if Port.info(port), do: shutdown(port)
        reraise error, __STACKTRACE__
    else
      result ->
        shutdown(port)
        result
    end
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

  defp environment(root) do
    unset =
      for {"UNIBROW_" <> _ = key, _} <- System.get_env(), do: {String.to_charlist(key), false}

    unset ++
      [
        {~c"UNIBROW_DATA_DIR", String.to_charlist(root)},
        {~c"UNIBROW_APP_ID", ~c"agent-unibrow-beam"},
        {~c"UNIBROW_START_URL", ~c"about:blank"},
        {~c"UNIBROW_BEAM_TRIAL", ~c"1"}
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
    true = Port.command(port, JSON.encode!(%{v: 1, id: id, op: op}))

    receive do
      {^port, {:data, packet}} -> decode!(packet, id)
      {^port, {:exit_status, code}} -> raise "shell exited during #{op} with status #{code}"
    after
      15_000 -> raise "no reply to #{op}"
    end
  end

  @doc false
  def decode!(packet, id) do
    case JSON.decode(packet) do
      {:ok, %{"v" => 1, "id" => ^id, "result" => result}} -> result
      _ -> raise "invalid or out-of-order shell reply"
    end
  end

  @doc false
  def check!([video, chart] = ids, before, current) do
    unless is_integer(video) and is_integer(chart) and video != chart and
             valid?(before, ids) and valid?(current, ids) do
      raise "lost the expected split or received an invalid sample"
    end

    [v1, c1] = before["images"]
    [v2, c2] = current["images"]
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
           "images" => [a, b],
           "total" => total,
           "dropped" => drops,
           "chart_frames" => frames
         },
         ids
       ) do
    tabs == ids and active in ids and
      Enum.all?([a, b, total, drops, frames], &(is_integer(&1) and &1 >= 0)) and drops <= total
  end

  defp valid?(_, _), do: false
end
