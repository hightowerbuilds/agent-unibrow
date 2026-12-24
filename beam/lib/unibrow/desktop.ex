defmodule Unibrow.Desktop do
  @moduledoc """
  Owns the desktop Port, logical tab identities and the SQLite checkpoint.
  The native window handles gestures immediately. Each write names the last
  revision observed here, so intervening native actions cancel stale work.
  """
  use GenServer
  alias Unibrow.Workspace
  alias Unibrow.Desktop.Store

  def start_link({root, exe}), do: start_link({root, exe, []})
  def start_link({root, exe, urls}), do: start_link({root, exe, urls, :standard})

  def start_link({_, _, _, mode} = opts) when mode in [:standard, :connected],
    do: GenServer.start_link(__MODULE__, opts)

  def state(pid), do: GenServer.call(pid, :state, 15_000)
  def command(pid, op), do: GenServer.call(pid, {:command, op}, 30_000)
  def stop(pid), do: GenServer.call(pid, :stop, 15_000)

  @impl true
  def init({root, executable, urls, mode}) do
    # flock holds the profile while the shell owns its CEF data directory.
    {:ok, tabs} = Workspace.start_link(:desktop)

    port =
      Port.open({:spawn_executable, System.find_executable("flock")}, [
        :binary,
        :exit_status,
        {:packet, 4},
        {:args, ["--nonblock", "--no-fork", Path.join(root, "desktop.lock"), executable]},
        {:env, environment(root, mode)}
      ])

    state = %{
      port: port,
      root: root,
      tabs: tabs,
      epoch: make_ref(),
      revision: 0,
      native: %{},
      docs: [],
      status: [],
      mode: mode,
      agent: nil,
      row: nil,
      closing: false,
      limit: false
    }

    {:ok, state, {:continue, {:start, urls}}}
  end

  defp environment(root, mode) do
    # Keep user preferences separate from test hooks, app identity and permissions.
    prefs = ~w(UNIBROW_SPELLCHECK UNIBROW_DISCARD_AFTER_SECS)
    allowed = if mode == :connected, do: ["UNIBROW_UCP_PROFILE" | prefs], else: prefs

    unset =
      for {"UNIBROW_" <> _ = k, _} <- System.get_env(),
          k not in allowed,
          do: {String.to_charlist(k), false}

    unset ++
      [
        {~c"UNIBROW_DATA_DIR", String.to_charlist(root)},
        {~c"UNIBROW_APP_ID", ~c"agent-unibrow-beam"},
        {~c"UNIBROW_EXPERIMENT_PROFILE", ~c"1"},
        {~c"UNIBROW_BEAM_DESKTOP", ~c"1"},
        {~c"UNIBROW_BEAM_CONNECTED", if(mode == :connected, do: ~c"1", else: ~c"0")},
        {~c"UNIBROW_BEAM_ACP",
         String.to_charlist(Unibrow.Commerce.acp_mode(mode, System.get_env("UNIBROW_ACP_MODE")))},
        {~c"UNIBROW_START_URL", ~c"unibrow://home/"}
      ]
  end

  @impl true
  def handle_continue({:start, urls}, state) do
    # Do not write the bootstrap tab over an existing checkpoint.
    {revision, initial} = ready(state)
    state = %{state | revision: revision}

    saved = Store.load(state.root)

    state =
      case Store.plan(saved, urls) do
        nil ->
          reconcile(state, initial)

        %{"session" => session, "keys" => keys} ->
          "accepted" = request(state, %{restore: %{session: session}})
          {rev, restored} = ready(state)
          if length(restored["ids"]) != length(keys), do: raise("Incomplete desktop restore")
          bindings = Map.new(Enum.zip(restored["ids"], keys))
          reconcile(%{state | revision: rev, row: saved}, restored, bindings)
      end

    IO.puts("Elixir workspace ready · #{state.mode} · #{map_size(state.native)} tab(s)")
    schedule()
    {:noreply, state}
  end

  defp ready(state, tries \\ 150)
  defp ready(_, 0), do: raise("Desktop did not become ready")

  defp ready(state, tries) do
    case request(state, "read") do
      %{"snapshot" => snapshot, "revision" => revision} ->
        agent_status!(snapshot["agent"], state.mode)
        {revision, snapshot}

      "waiting" ->
        Process.sleep(80)
        ready(state, tries - 1)

      _ ->
        raise "Unexpected desktop startup state"
    end
  end

  defp schedule, do: Process.send_after(self(), :sync, 200)

  @impl true
  def handle_info(:sync, %{closing: true} = state), do: {:noreply, state}

  def handle_info(:sync, state) do
    next = sync(state)
    schedule()
    {:noreply, next}
  catch
    {:final, snapshot} -> finish(state, snapshot)
  end

  def handle_info({port, {:data, bytes}}, %{port: port} = state) do
    %{"v" => 2, "id" => 0, "result" => %{"final" => snapshot}} = JSON.decode!(bytes)
    finish(state, snapshot)
  end

  def handle_info({port, {:exit_status, status}}, %{port: port} = state) do
    {:stop, if(status == 0, do: :normal, else: {:shell_exit, status}), state}
  end

  defp finish(state, snapshot) do
    next = reconcile(state, snapshot)

    receive do
      {port, {:exit_status, 0}} when port == state.port -> {:stop, :normal, next}
      {port, {:exit_status, code}} when port == state.port -> {:stop, {:shell_exit, code}, next}
    after
      10_000 -> {:stop, :shell_exit_timeout, next}
    end
  end

  @impl true
  def handle_call(:stop, _from, state) do
    "stopping" = request(state, "stop")
    {:reply, :ok, %{state | closing: true}}
  end

  def handle_call(action, from, state) do
    case action do
      :state ->
        next = sync(state)
        {:reply, Map.take(next, [:row, :native, :docs, :status, :agent, :revision, :limit]), next}

      {:command, op} ->
        with false <- state.limit,
             false <- state.agent["occupied"],
             {:ok, command} <- translate(op, state.native),
             "accepted" <- request(state, command) do
          {:reply, :ok, sync(state)}
        else
          "stale" -> {:reply, {:error, :stale}, sync(state)}
          _ -> {:reply, {:error, :declined}, state}
        end
    end
  catch
    {:final, snapshot} ->
      GenServer.reply(from, {:error, :closed})
      finish(state, snapshot)
  end

  defp sync(state) do
    case request(state, "read") do
      %{"revision" => rev, "snapshot" => snapshot} when rev > state.revision ->
        reconcile(%{state | revision: rev, limit: false}, snapshot)

      "limit" ->
        unless state.limit, do: IO.warn("Session save paused above 100 tabs")
        %{state | limit: true, revision: 0}

      "waiting" ->
        state

      "unchanged" ->
        # Rebind workers that restarted without a document.
        bind_documents(state)
        state

      _ ->
        raise "Invalid workspace revision"
    end
  end

  # Reject old shells and contradictory approval state before a restore or mutation.
  @doc false
  def agent_status!(
        %{
          "chat" => chat,
          "backend" => backend,
          "occupied" => busy,
          "approvals" => count,
          "background" => background,
          "connected" => connected
        } = agent,
        mode
      )
      when map_size(agent) == 6 and is_integer(chat) and
             backend in ~w(claude_code codex open_code anthropic_api) and is_boolean(busy) and
             is_integer(count) and count >= 0 and (count == 0 or busy) and
             is_integer(background) and background >= 0 and connected == (mode == :connected),
      do: agent

  def agent_status!(_, _),
    do: raise("Incompatible desktop agent status. Rebuild the debug shell.")

  defp reconcile(state, snapshot, restored \\ %{}) do
    %{"session" => session, "ids" => ids, "docs" => docs} = snapshot
    agent = agent_status!(snapshot["agent"], state.mode)

    unless is_list(ids) and ids == Enum.uniq(ids) and Enum.all?(ids, &(is_integer(&1) and &1 > 0)) and
             length(ids) == length(docs) and Enum.all?(docs, &(is_integer(&1) and &1 >= 0)),
           do: raise("Invalid native bindings")

    native =
      Map.new(ids, fn id ->
        key =
          state.native[id] || restored[id] ||
            Store.key()

        {id, key}
      end)

    keys = Enum.map(ids, &Map.fetch!(native, &1))
    # URI.new can be stricter than Chromium. Never take down the live
    # workspace because a single address cannot round-trip.
    session =
      update_in(session["urls"], fn urls ->
        Enum.map(urls, fn url -> if Store.address?(url), do: url, else: "unibrow://home/" end)
      end)

    row = %{"session" => session, "keys" => keys}
    unless Store.valid?(row), do: raise("Invalid workspace snapshot")

    for {id, key} <- state.native,
        !Map.has_key?(native, id),
        do: :ok = Workspace.close(state.tabs, key)

    for {id, key} <- native,
        !Map.has_key?(state.native, id),
        do: {:ok, _} = Workspace.bind(state.tabs, state.epoch, key, id)

    next = %{
      state
      | native: native,
        docs: docs,
        status: snapshot["status"],
        agent: agent,
        row: row
    }

    bind_documents(next)
    if row != state.row, do: Store.save(state.root, row)
    next
  end

  defp bind_documents(state) do
    workers =
      Map.new(Supervisor.which_children(state.tabs), fn {key, pid, _, _} -> {key, pid} end)

    by_key = Map.new(state.native, fn {id, key} -> {key, id} end)

    for {key, doc} <- Enum.zip(state.row["keys"], state.docs), doc > 0 do
      id = Map.fetch!(by_key, key)

      # One atomic update per worker. If a worker is restarting the
      # next poll sends it the current binding, even for unchanged pages.
      if is_pid(workers[key]) do
        case Workspace.sync(workers[key], state.epoch, id, doc) do
          :ok -> :ok
          {:error, :disconnected} -> :ok
          _ -> raise "Document revision regressed"
        end
      end
    end
  end

  @doc false
  def translate(op, native) do
    by_key = Map.new(native, fn {id, key} -> {key, id} end)

    case op do
      {:open, url} ->
        if Store.address?(url), do: {:ok, %{open: %{url: url}}}, else: :invalid

      {:navigate, key, url} when is_map_key(by_key, key) ->
        if Store.address?(url),
          do: {:ok, %{navigate: %{id: by_key[key], url: url}}},
          else: :invalid

      {action, key} when action in [:focus, :close] and is_map_key(by_key, key) ->
        {:ok, %{action => %{id: by_key[key]}}}

      {:split, keys, layout} when is_list(keys) and length(keys) in [0, 2, 3, 4] ->
        if Store.layout?(length(keys), layout) and keys == Enum.uniq(keys) and
             Enum.all?(keys, &Map.has_key?(by_key, &1)) do
          {:ok, %{split: %{ids: Enum.map(keys, &Map.fetch!(by_key, &1)), layout: layout}}}
        else
          :invalid
        end

      _ ->
        :invalid
    end
  end

  defp request(%{port: port, revision: rev}, op) do
    id = System.unique_integer([:positive, :monotonic])
    data = JSON.encode!(%{v: 2, id: id, revision: rev, op: op})
    if byte_size(data) > 1_048_576, do: raise("Workspace request too large")
    true = Port.command(port, data)

    receive do
      {^port, {:data, bytes}} when byte_size(bytes) <= 1_048_576 ->
        case JSON.decode(bytes) do
          {:ok, %{"v" => 2, "id" => ^id, "result" => result}} ->
            result

          {:ok, %{"v" => 2, "id" => 0, "result" => %{"final" => snapshot}}} ->
            throw({:final, snapshot})

          _ ->
            raise "Unexpected desktop reply"
        end

      {^port, {:exit_status, 1}} ->
        raise "Shell failed or workspace already open"

      {^port, {:exit_status, status}} ->
        raise "Shell exited (#{status})"
    after
      12_000 -> raise "Desktop command timed out. No command was retried."
    end
  end

  @impl true
  def terminate(_, state) do
    if Port.info(state.port), do: Port.close(state.port)
    if Process.alive?(state.tabs), do: Supervisor.stop(state.tabs)
  end

  @impl true
  def format_status(status), do: Map.merge(status, %{state: :private, message: :private})
end
