defmodule Mix.Tasks.Unibrow.Browse do
  use Mix.Task
  @shortdoc "Launch the persistent Elixir workspace or verify it with --check"
  @requirements ["app.start"]
  alias Unibrow.Desktop

  def run(args) do
    exe = Path.expand("../target/debug/agent-unibrow")

    unless File.regular?(exe),
      do: Mix.raise("Build the debug shell with cargo build --locked -p shell")

    for tool <- ~w(sqlite3 flock), !System.find_executable(tool), do: Mix.raise("Missing #{tool}")

    {mode, args} =
      case args do
        ["--connected" | rest] -> {:connected, rest}
        _ -> {:standard, args}
      end

    case args do
      ["--check"] when mode == :standard ->
        Desktop.Check.run(exe)

      ["--check-live"] when mode == :standard ->
        Desktop.Check.live(exe)

      urls when length(urls) <= 5 ->
        urls =
          Enum.map(urls, fn raw ->
            unless Desktop.Store.address?(raw),
              do:
                Mix.raise(
                  "Use a public HTTP(S) URL without credentials, fragments or sign-in parameters"
                )

            uri = URI.parse(raw)
            URI.to_string(%{uri | path: uri.path || "/"})
          end)

        base = System.get_env("XDG_DATA_HOME")

        base =
          if base && Path.type(base) == :absolute, do: base, else: Path.expand("~/.local/share")

        root = Path.join(base, "agent-unibrow-beam")
        File.mkdir_p!(root)

        unless File.lstat!(root).type == :directory,
          do: Mix.raise("Expected a private profile directory")

        File.chmod!(root, 0o700)
        {:ok, pid} = Desktop.start_link({root, exe, urls, mode})
        ref = Process.monitor(pid)

        receive do
          {:DOWN, ^ref, :process, ^pid, :normal} -> :ok
          {:DOWN, ^ref, :process, ^pid, _} -> Mix.raise("Elixir workspace stopped unexpectedly")
        end

      _ ->
        Mix.raise(
          "Usage: scripts/beam unibrow.browse [--check | --check-live | [--connected] URL ...]"
        )
    end
  end
end
