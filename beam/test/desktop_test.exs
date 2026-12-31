defmodule Unibrow.DesktopTest do
  use ExUnit.Case, async: true
  alias Unibrow.{Desktop, Workspace}
  alias Unibrow.Desktop.Store

  @urls ["https://one.test/page", "https://two.test/"]

  test "a slow workspace read stays single-flight and accepts only its own reply" do
    port = make_ref()
    state = %{port: port, poll: 11, closing: false}
    assert {:noreply, ^state} = Desktop.handle_info(:sync, state)

    reply = fn id -> {port, {:data, JSON.encode!(%{v: 2, id: id, result: "waiting"})}} end

    assert_raise RuntimeError, "Unexpected desktop reply", fn ->
      Desktop.handle_info(reply.(10), state)
    end

    assert {:noreply, %{poll: nil}} = Desktop.handle_info(reply.(11), state)
    assert_receive :sync, 1_000
  end

  @tag :tmp_dir
  test "an unexpected shell exit flushes the latest pending checkpoint", %{tmp_dir: root} do
    port = make_ref()
    Store.load(root)
    row = Store.plan(nil, @urls)
    state = %{port: port, checkpoint: make_ref(), root: root, row: row}

    assert {:stop, {:shell_exit, 1}, %{checkpoint: nil}} =
             Desktop.handle_info({port, {:exit_status, 1}}, state)

    assert Store.load(root) == row
  end

  test "agent status must match the requested permissions and protect pending reviews" do
    idle = %{
      "chat" => 1,
      "backend" => "claude_code",
      "occupied" => false,
      "approvals" => 0,
      "background" => 1,
      "connected" => false
    }

    assert Desktop.agent_status!(idle, :standard) == idle
    reviewing = %{idle | "occupied" => true, "approvals" => 1, "connected" => true}
    assert Desktop.agent_status!(reviewing, :connected) == reviewing

    for invalid <- [
          nil,
          reviewing,
          %{idle | "approvals" => 1},
          %{idle | "occupied" => nil},
          Map.put(idle, "prompt", "private")
        ] do
      assert_raise RuntimeError, fn -> Desktop.agent_status!(invalid, :standard) end
    end

    assert_raise RuntimeError, fn -> Desktop.agent_status!(idle, :connected) end
  end

  @tag :tmp_dir
  test "SQLite preserves stable identities, order, mute, split and active tab", %{tmp_dir: root} do
    assert Store.load(root) == nil
    first = Store.plan(nil, @urls)
    row = first |> put_in(["session", "muted"], [1]) |> put_in(["session", "active"], 1)
    assert :ok == Store.save(root, row)
    assert Store.load(root) == row
    assert Store.plan(row, []) == row
    added = Store.plan(row, ["https://three.test/", "https://four.test/"])
    assert Enum.take(added["keys"], 2) == row["keys"]
    assert %{"active" => 2, "split" => [2, 3], "muted" => [1]} = added["session"]
    assert [%{"tabs" => [0, 1], "focused" => 1}, %{"tabs" => [2, 3]}] = added["session"]["frames"]
    resized = put_in(added, ["session", "frames", Access.at(0), "widths"], %{"2" => [0.35]})
    resized = put_in(resized, ["session", "frames", Access.at(1), "name"], "Research 📚")
    resized = put_in(resized, ["session", "frames", Access.at(1), "collapsed"], true)
    resized = put_in(resized, ["session", "frames", Access.at(1), "color"], 3)
    Store.save(root, resized)
    assert Store.load(root) == resized
    refute Store.valid?(put_in(resized, ["session", "frames", Access.at(1), "collapsed"], 1))
    refute Store.valid?(put_in(resized, ["session", "frames", Access.at(1), "color"], 4))

    for bad <- ["x\ny", String.duplicate("x", 49), 123] do
      refute Store.valid?(put_in(resized, ["session", "frames", Access.at(1), "name"], bad))
    end

    refute Store.valid?(put_in(resized, ["session", "frames", Access.at(0), "unknown"], true))
    refute Store.valid?(put_in(resized, ["session", "frames", Access.at(0), "tabs"], [1, 2]))
    refute Store.valid?(put_in(resized, ["session", "frames", Access.at(0), "focused"], 3))

    refute Store.valid?(
             put_in(resized, ["session", "frames", Access.at(0), "widths"], %{"2" => []})
           )
  end

  @tag :tmp_dir
  test "legacy checkpoints keep layout choices and gain a five-pane default", %{tmp_dir: root} do
    Store.load(root)
    row = Store.plan(nil, @urls) |> put_in(["session", "layouts"], ~w(Rows Left Right Grid))
    Store.save(root, row)
    path = Path.join(root, "workspace.sqlite3")

    {"", 0} =
      System.cmd("sqlite3", [
        "-init",
        "/dev/null",
        path,
        "UPDATE desktop SET payload=json_remove(payload, '$.session.layouts[3]');"
      ])

    assert Store.load(root) == row
    five = Store.plan(Store.load(root), List.duplicate(hd(@urls), 5))
    assert five["session"]["split"] == [2, 3, 4, 5, 6]
    Store.save(root, five)
    assert Store.load(root) == five
  end

  test "join limits and layout choices follow the pane count" do
    ids = %{1 => "a", 2 => "b", 3 => "c", 4 => "d", 5 => "e", 6 => "f"}

    for layout <- ~w(Grid Columns Left Right Top Rows) do
      assert {:ok, %{split: %{ids: [5, 2, 3, 4, 1], layout: ^layout}}} =
               Desktop.translate({:split, ~w(e b c d a), layout}, ids)
    end

    assert :invalid = Desktop.translate({:split, ~w(a b), "Top"}, ids)
    assert :invalid = Desktop.translate({:split, ~w(a b c d e f), "Grid"}, ids)
  end

  @tag :tmp_dir
  test "invalid payloads and versions are rejected without overwriting the database", %{
    tmp_dir: root
  } do
    Store.load(root)
    row = Store.plan(nil, @urls)
    Store.save(root, row)

    for invalid <- [
          Map.put(row, "keys", List.duplicate(hd(row["keys"]), 2)),
          put_in(row, ["session", "active"], -1),
          put_in(row, ["session", "split"], [0, 0]),
          put_in(row, ["session", "muted"], [3]),
          put_in(row, ["session", "layouts"], ["Grid", "Grid", "Grid"]),
          put_in(row, ["session", "action"], "submit"),
          put_in(row, ["session", "urls"], ["file:///etc/passwd", "https://a.test/"])
        ] do
      assert_raise RuntimeError, fn -> Store.save(root, invalid) end
      assert Store.load(root) == row
    end

    path = Path.join(root, "workspace.sqlite3")
    {"", 0} = System.cmd("sqlite3", ["-init", "/dev/null", path, "UPDATE desktop SET version=2;"])
    assert_raise RuntimeError, fn -> Store.load(root) end

    {"2\n", 0} =
      System.cmd("sqlite3", ["-init", "/dev/null", path, "SELECT version FROM desktop;"])
  end

  test "only web addresses and the internal home can be restored" do
    for url <- ["unibrow://home/", "https://a.test/one?q=a", "http://127.0.0.1:8080/"] do
      assert Store.address?(url)
    end

    for url <- [
          "javascript:alert(1)",
          "file:///tmp/a",
          "data:text/html,a",
          "chrome://kill",
          "https://a:b@a.test/",
          "https://a.test/#private",
          "https://a.test/?%74oken=x",
          "https://a.test/?PASSWORD=y",
          "https://a.test/?session=1",
          nil
        ] do
      refute Store.address?(url)
      assert Desktop.translate({:open, url}, %{}) == :invalid
    end
  end

  test "commands resolve logical IDs only inside the current tab set" do
    assert {:ok, %{focus: %{id: 8}}} = Desktop.translate({:focus, "a"}, %{8 => "a"})
    assert :invalid = Desktop.translate({:close, "a"}, %{8 => "b"})
    assert :invalid = Desktop.translate({:split, ["b", "b"], nil}, %{8 => "b"})
    assert :invalid = Desktop.translate({:navigate, "a", "https://a.test/"}, %{8 => "b"})
    assert :invalid = Desktop.translate({:eval, "anything"}, %{})
  end

  test "a newer desktop document cancels pending work and rejects stale bindings" do
    tabs = start_supervised!({Workspace, :desktop})
    key = Store.key()
    session = make_ref()
    {:ok, pid} = Workspace.bind(tabs, session, key, 5)
    assert :ok = Workspace.sync(pid, session, 5, 1)
    {:ok, token} = Workspace.call(tabs, key, :observe)
    assert :ok = Workspace.sync(pid, session, 5, 2)
    assert {:error, :stale} = Workspace.call(tabs, key, {:commit, token, 5, 2, key})
    assert {:error, :stale} = Workspace.sync(pid, session, 5, 1)
    assert {:error, :stale} = Workspace.sync(pid, make_ref(), 5, 3)
    assert {5, 2} = Workspace.call(tabs, key, :binding)
  end

  test "a prior shell cannot commit a document under a reused tab ID" do
    tabs = start_supervised!({Workspace, :desktop})
    key = Store.key()
    {:ok, _} = Workspace.bind(tabs, make_ref(), key, 3)
    {:ok, token} = Workspace.call(tabs, key, :observe)
    :ok = Workspace.close(tabs, key)
    {:ok, _} = Workspace.bind(tabs, make_ref(), key, 3)
    assert {:error, :stale} = Workspace.call(tabs, key, {:commit, token, 3, 5, key})
    assert {3, nil} = Workspace.call(tabs, key, :binding)
  end
end
