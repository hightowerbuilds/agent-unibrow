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
end
