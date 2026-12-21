defmodule Unibrow.TrialTest do
  use ExUnit.Case, async: true
  alias Unibrow.Trial

  @first %{
    "tabs" => [4, 9],
    "active" => 4,
    "images" => [7, 8],
    "total" => 8,
    "dropped" => 0,
    "chart_frames" => 13
  }
  @last %{@first | "images" => [9, 10], "total" => 26, "dropped" => 1, "chart_frames" => 70}

  test "correlates responses and rejects incompatible, stale or malformed messages" do
    assert Trial.decode!(~s({"v":1,"id":7,"result":"waiting"}), 7) == "waiting"

    for packet <- [~s({"v":1,"id":6,"result":0}), ~s({"v":2,"id":7,"result":0}), "bad"] do
      assert_raise RuntimeError, fn -> Trial.decode!(packet, 7) end
    end
  end

  test "accepts new frames in both panes, including a user focus change" do
    assert :ok == Trial.check!([4, 9], @first, %{@last | "active" => 9})
  end

  test "fails closed on a lost pane, replaced tab, stalled image, stalled fixture or counter reset" do
    for patch <- [
          %{"tabs" => [4, 10]},
          %{"active" => 10},
          %{"images" => [7, 10]},
          %{"images" => [9, 8]},
          %{"chart_frames" => 13},
          %{"total" => 9},
          %{"total" => 2},
          %{"dropped" => nil}
        ] do
      assert_raise RuntimeError, fn -> Trial.check!([4, 9], @first, Map.merge(@last, patch)) end
    end

    assert_raise RuntimeError, fn -> Trial.check!([4, 9], @first, "split_lost") end
  end

  test "correlates both pane counts, focus, and the newly painted marker" do
    sample = %{
      "active" => 9,
      "counts" => [1, 1],
      "meters" => [%{"latency_us" => 1}, %{"latency_us" => 18_901}]
    }

    assert Trial.validate_input!([4, 9], sample, 2) == 18_901

    for patch <- [
          %{"active" => 4},
          %{"counts" => [2, 0]},
          %{"counts" => [nil, 1]},
          %{"meters" => [%{"latency_us" => 1}, %{"latency_us" => nil}]}
        ] do
      assert_raise RuntimeError, fn ->
        Trial.validate_input!([4, 9], Map.merge(sample, patch), 2)
      end
    end
  end

  test "p95 uses the nearest rank and includes slow samples" do
    assert Trial.p95([10]) == 10
    assert Trial.p95(Enum.to_list(20..1//-1)) == 19
    assert Trial.p95(Enum.to_list(1..600)) == 570
  end
end
