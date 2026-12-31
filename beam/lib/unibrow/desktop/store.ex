defmodule Unibrow.Desktop.Store do
  @moduledoc "One versioned SQLite checkpoint per Elixir browser profile."

  @multi ~w(Grid Columns Left Right Top Rows)
  @layouts [~w(Columns Rows), @multi, @multi, @multi]
  @home "unibrow://home/"

  def layout?(n, nil) when n in [0, 2, 3, 4, 5], do: true
  def layout?(n, name) when n in 2..5, do: name in Enum.at(@layouts, n - 2)
  def layout?(_, _), do: false

  def key, do: Base.encode16(:crypto.strong_rand_bytes(16), case: :lower)

  def plan(row, []), do: row

  def plan(saved, urls) when length(urls) in 1..5 do
    empty = %{
      "keys" => [],
      "session" => %{
        "urls" => [],
        "muted" => [],
        "split" => [],
        "clean" => false,
        "layouts" => ["Columns", "Columns", "Grid", "Grid"]
      }
    }

    %{"keys" => keys, "session" => session} = saved || empty
    offset = length(keys)
    if offset + length(urls) > 100, do: raise("Close some tabs before opening a new group")

    split =
      if length(urls) == 1,
        do: session["split"],
        else: Enum.to_list(offset..(offset + length(urls) - 1))

    next =
      Map.merge(session, %{
        "urls" => session["urls"] ++ urls,
        "active" => offset,
        "split" => split
      })

    # Opening another group on launch keeps the previous frames. Upgrade a
    # single legacy split on demand, retaining its last focused member.
    next =
      if length(urls) > 1 and session["split"] != [] do
        previous = Map.get_lazy(session, "frames", fn -> [frame(session)] end)
        Map.put(next, "frames", previous ++ [frame(next)])
      else
        next
      end

    row = %{"keys" => keys ++ Enum.map(urls, fn _ -> key() end), "session" => next}
    unless valid?(row), do: raise("Invalid startup URLs")
    row
  end

  defp frame(%{"split" => tabs, "active" => active, "layouts" => layouts}) do
    %{
      "tabs" => tabs,
      "focused" => if(active in tabs, do: active, else: hd(tabs)),
      "layout" => Enum.at(layouts, length(tabs) - 2),
      "widths" => %{}
    }
  end

  def valid?(
        %{
          "keys" => keys,
          "session" =>
            %{
              "urls" => urls,
              "active" => active,
              "split" => split,
              "muted" => muted,
              "layouts" => layouts,
              "clean" => false
            } = session
        } = row
      )
      when is_list(keys) and is_list(urls) and is_list(split) and is_list(muted) and
             is_list(layouts) and is_integer(active) and
             map_size(row) == 2 do
    n = length(urls)

    indices = fn xs ->
      xs == Enum.uniq(xs) and Enum.all?(xs, &(is_integer(&1) and &1 >= 0 and &1 < n))
    end

    n in 1..100 and length(keys) == n and keys == Enum.uniq(keys) and
      Enum.all?(keys, &(is_binary(&1) and Regex.match?(~r/\A[0-9a-f]{32}\z/, &1))) and
      indices.([active]) and indices.(split) and length(split) in [0, 2, 3, 4, 5] and
      valid_frames?(session, indices) and
      indices.(muted) and
      length(layouts) == length(@layouts) and
      Enum.zip(layouts, @layouts) |> Enum.all?(fn {l, options} -> l in options end) and
      Enum.all?(urls, &address?/1)
  end

  def valid?(_), do: false

  defp valid_frames?(
         %{"frames" => frames, "split" => split, "active" => active} = session,
         indices
       )
       when map_size(session) == 7 and is_list(frames) and length(frames) in 1..50 do
    Enum.all?(frames, fn
      %{"tabs" => tabs, "focused" => focus, "layout" => layout, "widths" => widths} = f
      when is_list(tabs) and length(tabs) in 2..5 and is_binary(layout) ->
        valid_name?(f) and focus in tabs and layout?(length(tabs), layout) and
          valid_widths?(widths) and
          (active not in tabs or (tabs == split and focus == active))

      _ ->
        false
    end) and Enum.any?(frames, &(&1["tabs"] == split)) and
      indices.(Enum.flat_map(frames, & &1["tabs"]))
  end

  defp valid_frames?(session, _), do: map_size(session) == 6

  # Which of the four colors marks the frame.
  defp valid_name?(%{"color" => color} = frame) when color in 0..3,
    do: valid_name?(Map.delete(frame, "color"))

  # Written only when the frame is folded in the tab bar.
  defp valid_name?(%{"collapsed" => true} = frame),
    do: valid_name?(Map.delete(frame, "collapsed"))

  defp valid_name?(%{"name" => name} = frame) when map_size(frame) == 5 and is_binary(name) do
    length(String.codepoints(name)) <= 48 and String.trim(name) == name and
      not Regex.match?(~r/\p{Cc}/u, name)
  end

  defp valid_name?(frame), do: map_size(frame) == 4

  defp valid_widths?(widths) when is_map(widths) do
    Enum.all?(widths, fn
      {key, cuts} when key in ~w(2 3 4 5) and is_list(cuts) ->
        length(cuts) == String.to_integer(key) - 1 and
          Enum.all?(cuts, &(is_number(&1) and &1 > 0 and &1 < 1)) and
          cuts == Enum.sort(Enum.uniq(cuts))

      _ ->
        false
    end)
  end

  defp valid_widths?(_), do: false

  # Native session::restorable is the first filter and runs again on restore.
  def address?(@home), do: true

  def address?(url) when is_binary(url) and byte_size(url) <= 8192 do
    case URI.new(url) do
      {:ok, %URI{scheme: s, host: h, userinfo: nil, fragment: nil, query: q}}
      when s in ["http", "https"] and is_binary(h) and h != "" ->
        !String.contains?(url, ["\\", "\n", "\r"]) and
          !Enum.any?(URI.query_decoder(q || ""), fn {key, _} ->
            String.contains?(
              String.downcase(key),
              ~w(token password secret signature session code api_key)
            )
          end)

      _ ->
        false
    end
  rescue
    ArgumentError -> false
  end

  def address?(_), do: false

  # Preserve the layout preferences from the four-pane workspace.
  defp upgrade(%{"session" => %{"layouts" => [a, b, c]}} = row) do
    put_in(row, ["session", "layouts"], [a, b, c, "Grid"])
  end

  defp upgrade(row), do: row

  def load(root) do
    case sql(root, """
         CREATE TABLE IF NOT EXISTS desktop (id INTEGER PRIMARY KEY CHECK (id=1), version INTEGER NOT NULL, payload TEXT NOT NULL);
         SELECT version || '|' || hex(payload) FROM desktop;
         """) do
      "" ->
        nil

      "1|" <> hex ->
        with {:ok, bytes} <- Base.decode16(hex),
             {:ok, row} <- JSON.decode(bytes),
             row = upgrade(row),
             true <- valid?(row) do
          row
        else
          _ -> raise "Invalid desktop checkpoint. The original has been preserved."
        end

      _ ->
        raise "Unsupported desktop checkpoint version"
    end
  end

  def save(root, row) do
    unless valid?(row), do: raise("Refusing invalid desktop checkpoint")
    hex = Base.encode16(JSON.encode!(row))

    "" =
      sql(
        root,
        "BEGIN IMMEDIATE; REPLACE INTO desktop VALUES(1,1,CAST(X'#{hex}' AS TEXT)); COMMIT;"
      )

    :ok
  end

  # Use stdin so URLs and large sessions never appear in process arguments.
  defp sql(root, query) do
    port =
      Port.open({:spawn_executable, System.find_executable("sqlite3")}, [
        :binary,
        :exit_status,
        args: ["-batch", "-bail", "-init", "/dev/null", Path.join(root, "workspace.sqlite3")]
      ])

    try do
      true = Port.command(port, [query, "\n.quit\n"])
      collect(port, "")
    after
      if Port.info(port), do: Port.close(port)
    end
  end

  defp collect(port, acc) do
    receive do
      {^port, {:data, data}} when byte_size(acc) + byte_size(data) < 2_100_000 ->
        collect(port, acc <> data)

      {^port, {:exit_status, 0}} ->
        String.trim(acc)

      {^port, _} ->
        raise "Workspace database operation failed"
    after
      5000 -> raise "Workspace database timed out"
    end
  end
end
