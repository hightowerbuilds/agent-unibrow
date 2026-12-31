defmodule Unibrow.Desktop.Check do
  @moduledoc "Real browser launches against disposable loopback pages."
  alias Unibrow.Desktop

  def run(exe) do
    {:ok, socket} =
      :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}, packet: :line])

    {:ok, port} = :inet.port(socket)
    server = spawn_link(fn -> serve(socket) end)
    base = "http://127.0.0.1:#{port}"
    {out, 0} = System.cmd("mktemp", ["-d", "/tmp/unibrow-desktop.XXXXXXXX"])
    root = String.trim(out)

    try do
      first =
        launch(root, exe, fn pid ->
          initial = Desktop.state(pid)
          %{"occupied" => false, "connected" => false, "approvals" => 0} = initial.agent
          false = Map.has_key?(initial.row, "agent")
          [a] = initial.row["keys"]
          :ok = command(pid, {:navigate, a, base <> "/first"})
          wait(pid, [base <> "/first"])
          :ok = command(pid, {:open, base <> "/second"})
          [^a, b] = wait(pid, [base <> "/first", base <> "/second"]).row["keys"]
          :ok = command(pid, {:open, base <> "/third"})

          [^a, ^b, c] =
            wait(pid, [base <> "/first", base <> "/second", base <> "/third"]).row["keys"]

          :ok = command(pid, {:split, [c, a, b], "Left"})
          :ok = command(pid, {:focus, a})
          :ok = command(pid, {:navigate, b, base <> "/background"})
          state = wait(pid, [base <> "/first", base <> "/background", base <> "/third"])
          %{"active" => 0, "split" => [2, 0, 1]} = state.row["session"]
          # Rebinding must work even when no navigation follows a worker crash.
          %{tabs: tabs} = :sys.get_state(pid)
          :ok = Unibrow.Recovery.restart_tab(tabs, b, fn -> Desktop.state(pid) end)
          :ok = command(pid, {:close, b})
          {:error, :declined} = command(pid, {:focus, b})
          :ok = command(pid, {:split, [c, a], "Rows"})
          :ok = command(pid, {:focus, a})
          result = wait(pid, [base <> "/first", base <> "/third"])

          %{"active" => 0, "split" => [1, 0], "layouts" => ["Rows", "Left", _, _]} =
            result.row["session"]

          result
        end)

      # Verify that history was written by the native browser before relaunch.
      {history, 0} =
        System.cmd("sqlite3", [
          "-readonly",
          "-init",
          "/dev/null",
          Path.join(root, "browsing.sqlite3"),
          "SELECT count(*) FROM visits WHERE url LIKE '#{base}/%';"
        ])

      true = String.to_integer(String.trim(history)) >= 3

      launch(root, exe, fn pid ->
        restored = wait(pid, first.row["session"]["urls"])
        true = restored.row == first.row
        [a, c] = restored.row["keys"]
        :ok = command(pid, {:focus, c})
        %{"active" => 1} = Desktop.state(pid).row["session"]
        :ok = command(pid, {:split, [], nil})
        :ok = command(pid, {:focus, a})
        %{"active" => 0, "split" => []} = Desktop.state(pid).row["session"]
      end)

      # With no split, only the selected tab should have a renderer. A
      # background navigation replaces its destination without a request.
      launch(root, exe, fn pid ->
        [a, c] = first.row["keys"]
        %{row: %{"keys" => [^a, ^c]}, docs: [_, 0]} = Desktop.state(pid)
        replacement = base <> "/replacement"
        :ok = command(pid, {:navigate, c, replacement})
        %{docs: [_, 0], row: %{"session" => %{"urls" => [_, ^replacement]}}} = Desktop.state(pid)
        :ok = command(pid, {:focus, c})
        # The first page might still be deferred if we switched immediately.
        :ok = command(pid, {:split, [a, c], "Rows"})
        wait(pid, [base <> "/first", replacement])
      end)

      five_root = Path.join(root, "five")
      File.mkdir_p!(five_root)
      urls = Enum.map(1..5, &"#{base}/pane-#{&1}")

      saved =
        launch(
          five_root,
          exe,
          fn pid ->
            [a, b, c, d, e] = wait(pid, urls).row["keys"]
            :ok = command(pid, {:split, [e, a, c, b, d], "Top"})
            row = wait(pid, urls).row

            %{"active" => 4, "split" => [4, 0, 2, 1, 3], "layouts" => [_, _, _, "Top"]} =
              row["session"]

            row
          end,
          urls
        )

      frames =
        launch(five_root, exe, fn pid ->
          ^saved = wait(pid, urls).row
          [a, b, c, d, e] = saved["keys"]
          :ok = command(pid, {:split, [a, b], "Rows"})
          :ok = command(pid, {:focus, b})
          :ok = command(pid, {:split, [e, c, d], "Left"})
          :ok = command(pid, {:focus, d})
          row = Desktop.state(pid).row

          [
            %{"tabs" => [4, 2, 3], "focused" => 3, "layout" => "Left"},
            %{"tabs" => [0, 1], "focused" => 1, "layout" => "Rows"}
          ] = row["session"]["frames"]

          row
        end)

      launch(five_root, exe, fn pid ->
        ^frames = Desktop.state(pid).row
        [_, b | _] = frames["keys"]
        :ok = command(pid, {:focus, b})
        %{"split" => [0, 1], "active" => 1} = Desktop.state(pid).row["session"]
        :ok = command(pid, {:split, [], nil})
        [%{"tabs" => [4, 2, 3]}] = Desktop.state(pid).row["session"]["frames"]
      end)

      IO.puts(
        "Desktop check passed · HTTP navigation, focus, close, history, five-pane layouts and lazy restore with stable tab identities"
      )
    after
      :gen_tcp.close(socket)
      Process.unlink(server)
      Process.exit(server, :shutdown)
      File.rm_rf!(root)
    end
  end

  def live(exe) do
    urls = ["https://example.com/", "https://example.org/"]
    {out, 0} = System.cmd("mktemp", ["-d", "/tmp/unibrow-live.XXXXXXXX"])
    root = String.trim(out)

    try do
      launch(
        root,
        exe,
        fn pid ->
          state = wait(pid, urls, 250)
          %{"active" => 0, "split" => [0, 1]} = state.row["session"]
          IO.puts("Live check passed · both HTTPS example pages completed in a split")
        end,
        urls
      )
    after
      File.rm_rf!(root)
    end
  end

  defp launch(root, exe, fun, urls \\ []) do
    {:ok, pid} = Desktop.start_link({root, exe, urls})
    ref = Process.monitor(pid)

    try do
      fun.(pid)
    after
      :ok = Desktop.stop(pid)

      receive do
        {:DOWN, ^ref, :process, ^pid, :normal} -> :ok
      after
        15_000 -> raise "Desktop did not exit"
      end
    end
  end

  # A page can finish loading between the last read and a command, which is
  # then refused as stale without being applied. Ask again, as callers do.
  defp command(pid, op, tries \\ 20) do
    case Desktop.command(pid, op) do
      {:error, :stale} when tries > 1 ->
        Process.sleep(50)
        command(pid, op, tries - 1)

      result ->
        result
    end
  end

  defp wait(pid, urls, tries \\ 100)
  defp wait(_, _, 0), do: raise("Expected navigation did not commit")

  defp wait(pid, urls, tries) do
    Process.sleep(100)
    state = Desktop.state(pid)

    if state.row["session"]["urls"] == urls and Enum.all?(state.docs, &(&1 > 0)) and
         Enum.all?(state.status, &(&1 == 200)) do
      state
    else
      wait(pid, urls, tries - 1)
    end
  end

  defp serve(socket) do
    case :gen_tcp.accept(socket) do
      {:ok, client} ->
        spawn(fn ->
          headers(client)
          body = "<title>Unibrow workspace check</title><p>Local test page</p>"

          :gen_tcp.send(client, [
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: ",
            Integer.to_string(byte_size(body)),
            "\r\n\r\n",
            body
          ])

          :gen_tcp.close(client)
        end)

        serve(socket)

      {:error, :closed} ->
        :ok
    end
  end

  defp headers(client) do
    case :gen_tcp.recv(client, 0, 3000) do
      {:ok, "\r\n"} -> :ok
      {:ok, _} -> headers(client)
      _ -> :ok
    end
  end
end
