defmodule Unibrow.Workspace do
  @moduledoc """
  A small supervised workspace for the local desktop pilot. Roles outlive a
  renderer. Each binding is scoped to one Port and one native tab.
  """
  use Supervisor
  alias Unibrow.Workspace.Tab

  @roles [:video, :quote, :chart]
  def start_link(:desktop), do: Supervisor.start_link(__MODULE__, :desktop)

  def start_link({session, bindings}) do
    Supervisor.start_link(__MODULE__, {session, bindings})
  end

  @impl true
  def init(:desktop),
    do: Supervisor.init([], strategy: :one_for_one, max_restarts: 3, max_seconds: 10)

  def init({session, bindings}) do
    ids = Enum.map(@roles, &Map.fetch!(bindings, &1))

    unless is_reference(session) and length(Enum.uniq(ids)) == 3 and
             Enum.all?(ids, &(is_integer(&1) and &1 > 0)) do
      raise ArgumentError, "invalid workspace bindings"
    end

    children =
      for role <- @roles do
        Supervisor.child_spec({Tab, {session, role, Map.fetch!(bindings, role)}}, id: role)
      end

    Supervisor.init(children, strategy: :one_for_one, max_restarts: 3, max_seconds: 10)
  end

  def call(workspace, role, message) do
    case List.keyfind(Supervisor.which_children(workspace), role, 0) do
      {_, pid, _, _} when is_pid(pid) -> GenServer.call(pid, message)
      _ -> {:error, :closed}
    end
  catch
    :exit, _ -> {:error, :disconnected}
  end

  def sync(pid, session, id, doc) do
    GenServer.call(pid, {:sync, session, id, doc})
  catch
    :exit, _ -> {:error, :disconnected}
  end

  def bind(workspace, session, key, id)
      when is_reference(session) and is_binary(key) and is_integer(id) and id > 0 do
    Supervisor.start_child(workspace, Supervisor.child_spec({Tab, {session, key, id}}, id: key))
  end

  def close(workspace, role) when role in @roles or is_binary(role) do
    with :ok <- Supervisor.terminate_child(workspace, role) do
      Supervisor.delete_child(workspace, role)
    end
  end

  defmodule Tab do
    @moduledoc false
    use GenServer
    def start_link(binding), do: GenServer.start_link(__MODULE__, binding)
    @impl true
    def init({session, role, id}) do
      {:ok, %{session: session, role: role, id: id, doc: nil, pending: nil, timer: nil}}
    end

    @impl true
    def handle_call({:sync, session, id, doc}, _, %{session: session, id: id, role: key} = state)
        when is_binary(key) and is_integer(doc) and doc > 0 and
               (is_nil(state.doc) or doc >= state.doc) do
      if state.doc == doc,
        do: {:reply, :ok, state},
        else: {:reply, :ok, %{clear(state) | doc: doc}}
    end

    def handle_call(:observe, _from, %{pending: nil} = state) do
      token = {state.session, state.id, make_ref()}
      timer = Process.send_after(self(), {:expire, token}, 5000)
      {:reply, {:ok, token}, %{state | pending: token, timer: timer}}
    end

    def handle_call(:observe, _, state), do: {:reply, {:error, :busy}, state}

    def handle_call(
          {:commit, token, id, doc, role},
          _,
          %{pending: token, id: id, role: role} = state
        )
        when not is_nil(token) and is_integer(doc) and doc > 0 do
      if state.doc == nil or doc >= state.doc do
        {:reply, :ok, %{clear(state) | doc: doc}}
      else
        {:reply, {:error, :stale}, state}
      end
    end

    def handle_call(:cancel, _, state), do: {:reply, :ok, clear(state)}
    def handle_call(:binding, _, state), do: {:reply, {state.id, state.doc}, state}
    def handle_call(_, _, state), do: {:reply, {:error, :stale}, state}

    @impl true
    def handle_info({:expire, token}, %{pending: token} = state) do
      # Expiring the request must not roll back the last committed document.
      {:noreply, clear(state)}
    end

    def handle_info({:expire, _}, state), do: {:noreply, state}

    defp clear(state) do
      if state.timer, do: Process.cancel_timer(state.timer)
      %{state | timer: nil, pending: nil}
    end
  end
end
