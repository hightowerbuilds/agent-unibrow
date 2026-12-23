defmodule Mix.Tasks.Unibrow.Trial do
  use Mix.Task
  @shortdoc "Run local CEF panes in an isolated debug shell"

  def run(args) do
    {opts, []} =
      OptionParser.parse!(args,
        strict: [
          seconds: :integer,
          probe: :boolean,
          resize_window: :boolean,
          buffered: :boolean,
          gpu: :boolean,
          synthetic: :boolean,
          fault: :string,
          workload: :boolean,
          demo: :boolean,
          recovery: :boolean
        ]
      )

    if opts[:recovery] && !opts[:demo], do: Mix.raise("Recovery drills require --demo")
    seconds = Keyword.get(opts, :seconds, 8)
    unless seconds in 1..3600, do: Mix.raise("Use --seconds 1 through 3600")

    if opts[:resize_window] && (!opts[:probe] || opts[:demo] || seconds < 8),
      do: Mix.raise("--resize-window requires a two-pane --probe lasting at least 8 seconds")

    if opts[:fault] && (!opts[:gpu] || opts[:fault] not in ~w(layout device missing lost)),
      do: Mix.raise("Use --gpu --fault with layout, device, missing or lost")

    if opts[:workload] && (!opts[:probe] || opts[:demo]),
      do: Mix.raise("Use --workload with --probe only")

    if opts[:synthetic] && (opts[:gpu] || opts[:probe] || opts[:demo]),
      do: Mix.raise("Run --synthetic alone")

    if opts[:buffered] && (opts[:gpu] || opts[:synthetic]), do: Mix.raise("Choose one renderer")
    profile = if opts[:gpu] || opts[:synthetic] || opts[:workload], do: "gpu", else: "debug"
    executable = Path.expand("../target/#{profile}/agent-unibrow")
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

      probe = Keyword.get(opts, :probe, false)

      demo = Keyword.get(opts, :demo, false)

      if demo do
        File.cp!(Application.app_dir(:unibrow, "priv/quote.html"), Path.join(root, "quote.html"))

        for role <- ["video", "chart"] do
          script = "demo-#{role}.js"
          File.cp!(Application.app_dir(:unibrow, "priv/#{script}"), Path.join(root, script))

          File.write!(Path.join(root, "#{role}.html"), ~s(<script src="#{script}"></script>), [
            :append
          ])
        end
      end

      if opts[:workload] do
        file = Path.join(root, "quote.html")
        File.cp!(Application.app_dir(:unibrow, "priv/quote.html"), file)

        File.write!(
          file,
          ~s(<label>Draft<input autocomplete="off"></label><script src="probe.js"></script>),
          [:append]
        )
      end

      if probe do
        File.cp!(Application.app_dir(:unibrow, "priv/probe.js"), Path.join(root, "probe.js"))

        for file <- ~w(video.html chart.html) do
          File.write!(Path.join(root, file), ~s(<script src="probe.js"></script>), [:append])
        end
      end

      result =
        Unibrow.Trial.run(executable, root, seconds, opts)

      Mix.shell().info("Local trial completed · #{JSON.encode!(result)}")
    after
      File.rm_rf!(root)
    end
  end
end
