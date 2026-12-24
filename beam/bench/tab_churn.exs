# Run with scripts/beam run bench/tab_churn.exs under a disposable display.
# Each sample includes the native command and Elixir's reconciliation read.
defmodule TabChurn do
  alias Unibrow.Desktop

  def run(exe) do
    {:ok, socket} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
    {:ok, port} = :inet.port(socket)
    spawn_link(fn -> serve(socket) end)
    warm = System.get_env("TAB_CHURN_WARM") == "1"
    web = warm or System.get_env("TAB_CHURN_WEB") == "1"
    count = String.to_integer(System.get_env("TAB_CHURN_COUNT", "12"))
    true = count in 1..99
    {out, 0} = System.cmd("mktemp", ["-d", "/tmp/unibrow-churn.XXXXXXXX"])
    root = String.trim(out)

    try do
      {:ok, pid} = Desktop.start_link({root, exe})
      ref = Process.monitor(pid)
      [first] = Desktop.state(pid).row["keys"]

      opens =
        for n <- 1..count do
          url = if web, do: "http://127.0.0.1:#{port}/#{n}", else: "unibrow://home/"

          sample =
            measure(pid, {:open, url}, fn row ->
              length(row["keys"]) == n + 1 and row["session"]["active"] == n and
                List.last(row["session"]["urls"]) == url
            end)

          if warm, do: wait_for_page(pid, 500)
          sample
        end

      [^first | more] = keys = Desktop.state(pid).row["keys"]
      if web, do: wait_for_page(pid, 500)

      focus =
        for _ <- 1..8, {key, index} <- Enum.with_index(keys) do
          measure(pid, {:focus, key}, fn row ->
            row["keys"] == keys and row["session"]["active"] == index
          end)
        end

      if web do
        submit(pid, {:focus, hd(more)}, 50)
        wait_for_page(pid, 500)
        submit(pid, {:focus, List.last(more)}, 50)
      end

      closes =
        for key <- Enum.reverse(more) do
          measure(pid, {:close, key}, fn row -> key not in row["keys"] end)
        end

      [^first] = Desktop.state(pid).row["keys"]
      :ok = Desktop.stop(pid)

      receive do
        {:DOWN, ^ref, :process, ^pid, :normal} -> :ok
      after
        15_000 -> raise "Timed out waiting for native exit"
      end

      %{"keys" => [^first]} = Desktop.Store.load(root)

      for {label, samples} <- [open: opens, focus: focus, close: closes] do
        sorted = Enum.sort(samples)
        n = length(samples)

        IO.puts(
          "tab-churn #{label} n=#{n} p50=#{Enum.at(sorted, div(n, 2)) / 1000}ms p95=#{Enum.at(sorted, ceil(n * 0.95) - 1) / 1000}ms max=#{List.last(sorted) / 1000}ms"
        )
      end
    after
      :gen_tcp.close(socket)
      File.rm_rf!(root)
    end
  end

  defp serve(socket) do
    case :gen_tcp.accept(socket) do
      {:ok, client} ->
        spawn(fn ->
          with {:ok, _} <- :gen_tcp.recv(client, 0, 3000) do
            Process.sleep(200)
            body = "<title>Delayed tab</title><p>Ready</p>"

            :gen_tcp.send(
              client,
              "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: #{byte_size(body)}\r\nConnection: close\r\n\r\n#{body}"
            )
          end

          :gen_tcp.close(client)
        end)

        serve(socket)

      {:error, :closed} ->
        :ok
    end
  end

  defp wait_for_page(_, 0), do: raise("The selected tab never finished loading")

  defp wait_for_page(pid, tries) do
    state = Desktop.state(pid)
    i = state.row["session"]["active"]

    unless Enum.at(state.status, i) == 200 && Enum.at(state.docs, i) > 0 do
      Process.sleep(20)
      wait_for_page(pid, tries - 1)
    end
  end

  defp measure(pid, command, check) do
    {micros, :ok} =
      :timer.tc(fn ->
        submit(pid, command, 50)
        observe(pid, check, 250)
      end)

    micros
  end

  defp submit(_, _, 0), do: raise("Desktop never became ready")

  defp submit(pid, cmd, n) do
    case Desktop.command(pid, cmd) do
      :ok ->
        :ok

      {:error, :stale} ->
        submit(pid, cmd, n - 1)

      {:error, :declined} ->
        Process.sleep(10)
        Desktop.state(pid)
        submit(pid, cmd, n - 1)
    end
  end

  defp observe(_, _, 0), do: raise("Workspace did not converge")

  defp observe(pid, check, n) do
    if check.(Desktop.state(pid).row) do
      :ok
    else
      Process.sleep(10)
      observe(pid, check, n - 1)
    end
  end
end

TabChurn.run(Path.expand(List.first(System.argv()) || "../target/debug/agent-unibrow"))
