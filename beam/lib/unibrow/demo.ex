defmodule Unibrow.Demo do
  @moduledoc "Exercise the local three-pane workflow with no network or external actions."
  alias Unibrow.{Workspace, Suggestion}

  def restored(request) do
    %{"video" => v, "quote" => q, "chart" => c} = request.("open")
    {:ok, workspace} = Workspace.start_link({make_ref(), %{video: v, quote: q, chart: c}})

    try do
      %{"series" => 0, "quote" => nil, "characters" => 0} = observe(request, workspace)
    after
      Supervisor.stop(workspace)
    end
  end

  def run(request, seconds, press, recovery) do
    %{"video" => v, "quote" => q, "chart" => c} = request.("open")
    {:ok, workspace} = Workspace.start_link({make_ref(), %{video: v, quote: q, chart: c}})

    try do
      start = observe(request, workspace)
      video = start["frames"]
      if press, do: "sent" = press.()
      first = wait_until(request, workspace, &match?({:lookup, "AST"}, Suggestion.decide(&1)))
      "accepted" = request.(%{lookup: %{snapshot: first["snapshot"]}})
      quote = wait_until(request, workspace, &match?({:propose, "AST"}, Suggestion.decide(&1)))

      unless Enum.at(quote["snapshot"]["docs"], 1) > Enum.at(first["snapshot"]["docs"], 1),
        do: raise("lookup did not commit a fresh quote")

      IO.puts("Local video · 00:01 · Aster Labs → AST")
      "stale" = request.(%{apply: %{snapshot: first["snapshot"]}})

      quote =
        if press do
          "sent" = press.()
          "stale" = request.(%{apply: %{snapshot: quote["snapshot"]}})
          next = wait_until(request, workspace, &(&1["characters"] == 2))
          {:propose, "AST"} = Suggestion.decide(next)
          next
        else
          quote
        end

      "applied" = request.(%{apply: %{snapshot: quote["snapshot"]}})
      current = observe(request, workspace)
      :already_present = Suggestion.decide(current)
      if current["series"] != 1, do: raise("unexpected chart legend")

      for i <- 1..seconds do
        if press, do: "sent" = press.()
        Process.sleep(1000)
        row = observe(request, workspace)
        if press && row["characters"] != i + 2, do: raise("lost input during chart update")
      end

      final = observe(request, workspace)

      unless final["series"] == 1 and final["verified"] == true and is_integer(final["frames"]) and
               final["frames"] > current["frames"] and
               final["chart_frames"] > current["chart_frames"],
             do: raise("playback or chart stopped")

      if recovery do
        worker = Unibrow.Recovery.restart_worker(workspace, fn -> observe(request, workspace) end)

        renderer =
          Unibrow.Recovery.reload_quote(request, final, fn -> observe(request, workspace) end)

        IO.puts("Worker restored in #{worker} ms · renderer restored in #{renderer} ms")
        Unibrow.Recovery.checkpoint(recovery, [v, c, q], final["snapshot"])
      else
        close_quote(workspace, request, final, v, q)
      end

      IO.puts("Verified one series, #{final["frames"] - video} video frames and preserved focus")
    after
      Supervisor.stop(workspace)
    end
  end

  defp close_quote(workspace, request, final, v, q) do
    # Close during a second background navigation. A held observer must lose its binding.
    {:ok, pending} = Workspace.call(workspace, :quote, :observe)
    "accepted" = request.(%{lookup: %{snapshot: final["snapshot"]}})
    %{"closed" => ^q, "active" => ^v} = request.(%{close_quote: %{id: q}})
    :ok = Workspace.close(workspace, :quote)
    {:error, :closed} = Workspace.call(workspace, :quote, {:commit, pending, q, 999, :quote})
  end

  defp wait_until(request, workspace, pred, left \\ 60)
  defp wait_until(_, _, _, 0), do: raise("no matching fixture observation")

  defp wait_until(request, workspace, pred, left) do
    data = observe(request, workspace)

    if pred.(data) do
      data
    else
      Process.sleep(100)
      wait_until(request, workspace, pred, left - 1)
    end
  end

  defp observe(request, workspace, left \\ 60)
  defp observe(_, _, 0), do: raise("local panes did not become ready")

  defp observe(request, workspace, left) do
    roles = [:video, :quote, :chart]

    tokens =
      Enum.map(roles, fn role ->
        {:ok, token} = Workspace.call(workspace, role, :observe)
        {role, token}
      end)

    case request.("observe") do
      "waiting" ->
        for role <- roles, do: Workspace.call(workspace, role, :cancel)
        Process.sleep(100)
        observe(request, workspace, left - 1)

      %{"snapshot" => %{"ids" => [_, _, _] = ids, "docs" => [_, _, _] = docs}} = data ->
        for {{role, token}, id, doc} <- Enum.zip([tokens, ids, docs]) do
          :ok = Workspace.call(workspace, role, {:commit, token, id, doc, role})
        end

        data

      _ ->
        raise "observation cancelled or stale"
    end
  end
end
