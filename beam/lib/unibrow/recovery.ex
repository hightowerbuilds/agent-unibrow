defmodule Unibrow.Recovery do
  @moduledoc """
  Failure drills for the disposable demo only. Each drill uses a fresh
  supervision tree. No action payload or website data is restored.
  """
  alias Unibrow.Workspace

  def now, do: System.monotonic_time(:millisecond)

  def elapsed(started, failure) do
    ms = now() - started
    if ms >= 5000, do: raise("#{failure} recovery exceeded the five-second budget")
    ms
  end

  defp terminate_pending(workspace, key) do
    {^key, pid, _, _} = List.keyfind(Supervisor.which_children(workspace), key, 0)
    {id, doc} = Workspace.call(workspace, key, :binding)
    {:ok, pending} = Workspace.call(workspace, key, :observe)
    ref = Process.monitor(pid)
    start = now()
    Process.exit(pid, :kill)

    receive do
      {:DOWN, ^ref, :process, ^pid, :killed} -> :ok
    after
      1000 -> raise "worker did not stop"
    end

    {id, doc, pending, start}
  end

  def restart_tab(workspace, key, refresh) do
    {id, doc, pending, _} = terminate_pending(workspace, key)

    await(fn ->
      refresh.()
      Workspace.call(workspace, key, :binding) == {id, doc}
    end)

    {:error, :stale} = Workspace.call(workspace, key, {:commit, pending, id, doc, key})
    :ok
  end

  def restart_worker(workspace, observe) do
    {id, doc, pending, start} = terminate_pending(workspace, :quote)
    await(fn -> Workspace.call(workspace, :quote, :binding) == {id, nil} end)
    {:error, :stale} = Workspace.call(workspace, :quote, {:commit, pending, id, doc, :quote})
    %{"quote" => "AST", "series" => 1} = observe.()
    {^id, ^doc} = Workspace.call(workspace, :quote, :binding)
    elapsed(start, :worker)
  end

  def reload_quote(request, previous, observe) do
    %{"ids" => [_, id, _], "docs" => [v, old, c]} = snapshot = previous["snapshot"]
    start = now()
    "accepted" = request.(%{crash_quote: %{snapshot: snapshot}})

    await(fn ->
      case request.(%{recover_quote: %{id: id}}) do
        "waiting" -> false
        "recovering" -> true
        _ -> raise "quote tab changed during recovery"
      end
    end)

    restored = observe.()
    [^v, new_doc, ^c] = restored["snapshot"]["docs"]

    unless new_doc > old and restored["series"] == 1 and restored["quote"] == "AST" and
             restored["frames"] > previous["frames"] and
             restored["chart_frames"] > previous["chart_frames"] do
      raise "renderer recovery affected the neighboring panes"
    end

    elapsed(start, :renderer)
  end

  def disconnect(port) do
    {:os_pid, pid} = Port.info(port, :os_pid)
    start = now()
    Port.close(port)
    await(fn -> not File.exists?("/proc/#{pid}") end)
    start
  end

  defp await(fun, tries \\ 150)
  defp await(_, 0), do: raise("failure drill timed out")

  defp await(fun, tries) do
    unless fun.() do
      Process.sleep(20)
      await(fun, tries - 1)
    end
  end

  def checkpoint(root, ids, %{"ids" => display}) do
    # Native creation order is video, chart, quote. Persist visual order as
    # indices so process-local IDs never cross a restart.
    split = Enum.map(display, fn id -> Enum.find_index(ids, &(&1 == id)) end)

    :ok =
      Unibrow.Layout.save(root, %{
        "urls" => ~w(fixture:video fixture:chart fixture:quote),
        "active" => 0,
        "split" => split
      })
  end

  def restore(root) do
    with {:ok, layout, :review} <- Unibrow.Layout.load(root) do
      visible = Enum.map(layout["split"], &Enum.at(layout["urls"], &1))

      case {Enum.at(layout["urls"], layout["active"]), visible} do
        {"fixture:video", ["fixture:video", "fixture:quote", "fixture:chart"]} ->
          {:ok, :demo, :review}

        _ ->
          {:error, :invalid_layout}
      end
    end
  end
end
