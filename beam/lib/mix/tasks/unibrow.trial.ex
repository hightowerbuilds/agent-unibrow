defmodule Mix.Tasks.Unibrow.Trial do
  use Mix.Task
  @shortdoc "Run two local CEF panes in an isolated debug shell"

  def run(args) do
    {opts, []} = OptionParser.parse!(args, strict: [seconds: :integer])
    seconds = Keyword.get(opts, :seconds, 8)
    unless seconds in 1..3600, do: Mix.raise("Use --seconds 1 through 3600")
    executable = Path.expand("../target/debug/agent-unibrow")
    unless File.regular?(executable), do: Mix.raise("Build the debug shell first")

    {dir, 0} = System.cmd("mktemp", ["-d", "/tmp/unibrow-beam.XXXXXXXX"])
    root = String.trim(dir)

    try do
      for file <- ~w(video.html chart.html trial.css) do
        File.cp!(Application.app_dir(:unibrow, "priv/#{file}"), Path.join(root, file))
      end

      {_, 0} =
        System.cmd(
          "ffmpeg",
          ~w(-nostdin -loglevel error -f lavfi -i testsrc2=size=640x360:rate=24
        -t 5 -an -c:v libvpx -threads 2 -deadline realtime -b:v 900k) ++
            [Path.join(root, "movie.webm")]
        )

      result = Unibrow.Trial.run(executable, root, seconds)
      Mix.shell().info("Two-pane smoke passed · #{JSON.encode!(result)}")
    after
      File.rm_rf!(root)
    end
  end
end
