defmodule Unibrow.WorkspaceTest do
  use ExUnit.Case, async: true
  alias Unibrow.Workspace, as: W

  setup do
    workspace = start_supervised!({W, {make_ref(), %{video: 1, quote: 2, chart: 3}}})
    %{w: workspace}
  end

  test "late events after cancellation or close cannot change another tab", %{w: w} do
    {:ok, token} = W.call(w, :quote, :observe)
    assert {:error, :busy} == W.call(w, :quote, :observe)
    assert :ok == W.call(w, :quote, :cancel)
    assert {:error, :stale} == W.call(w, :quote, {:commit, token, 2, 2, :quote})
    {:ok, second} = W.call(w, :quote, :observe)
    assert :ok == W.close(w, :quote)
    assert {:error, :closed} == W.call(w, :quote, {:commit, second, 2, 3, :quote})
    assert {1, nil} == W.call(w, :video, :binding)
  end

  test "rejects duplicate, out of order and cross-document replies", %{w: w} do
    {:ok, token} = W.call(w, :video, :observe)

    for {id, role} <- [{2, :video}, {1, :chart}] do
      assert {:error, :stale} == W.call(w, :video, {:commit, token, id, 5, role})
    end

    event = {:commit, token, 1, 5, :video}
    assert :ok == W.call(w, :video, event)
    assert {:error, :stale} == W.call(w, :video, event)
    {:ok, second} = W.call(w, :video, :observe)
    assert {:error, :stale} == W.call(w, :video, {:commit, second, 1, 4, :video})
    assert {1, 5} == W.call(w, :video, :binding)
  end

  test "an expired request cannot roll back a document or expire its successor", %{w: w} do
    {:video, worker, _, _} = List.keyfind(Supervisor.which_children(w), :video, 0)
    {:ok, first} = W.call(w, :video, :observe)
    :ok = W.call(w, :video, {:commit, first, 1, 5, :video})
    {:ok, expired} = W.call(w, :video, :observe)
    send(worker, {:expire, expired})
    assert {1, 5} == W.call(w, :video, :binding)
    {:ok, fresh} = W.call(w, :video, :observe)
    send(worker, {:expire, expired})
    assert {:error, :stale} == W.call(w, :video, {:commit, expired, 1, 6, :video})
    assert {:error, :stale} == W.call(w, :video, {:commit, fresh, 1, 4, :video})
    assert :ok == W.call(w, :video, {:commit, fresh, 1, 6, :video})
  end

  test "replay recorded tab bindings through background navigation and close" do
    events =
      Path.join(__DIR__, "fixtures/demo.jsonl")
      |> File.stream!()
      |> Enum.map(&JSON.decode!/1)

    ids = Enum.map(events, & &1["id"])
    assert ids == Enum.sort(Enum.uniq(ids))
    samples = Enum.filter(events, &Map.has_key?(&1, "docs"))
    %{"tabs" => [v, q, c], "docs" => [video, initial, chart]} = hd(samples)
    {:ok, w} = W.start_link({make_ref(), %{video: v, quote: q, chart: c}})

    try do
      for %{"tabs" => tabs, "docs" => docs} <- samples do
        for {role, tab, doc} <- Enum.zip([[:video, :quote, :chart], tabs, docs]) do
          {:ok, token} = W.call(w, role, :observe)
          assert :ok == W.call(w, role, {:commit, token, tab, doc, role})
        end
      end

      {^q, latest} = W.call(w, :quote, :binding)
      assert latest > initial
      {:ok, pending} = W.call(w, :quote, :observe)
      assert Enum.find(events, &(&1["op"] == "close_quote"))["closed"] == q
      :ok = W.close(w, :quote)
      assert {:error, :closed} == W.call(w, :quote, {:commit, pending, q, latest, :quote})
      assert {v, video} == W.call(w, :video, :binding)
      assert {c, chart} == W.call(w, :chart, :binding)
    after
      Supervisor.stop(w)
    end
  end
end
