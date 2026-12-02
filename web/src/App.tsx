import { NavLink, Route, Routes } from 'react-router-dom';
import { liveRooms } from './api/client';
import { AdminRoom } from './pages/AdminRoom';
import { Admins } from './pages/Admins';
import { CodeRedirect } from './pages/CodeRedirect';
import { CreateRoom } from './pages/CreateRoom';
import { GamePage } from './pages/GamePage';
import { Games } from './pages/Games';
import { Home } from './pages/Home';
import { LobbyPage } from './pages/LobbyPage';
import { NewLobby } from './pages/NewLobby';
import { NotFound } from './pages/NotFound';
import { PlayRoom } from './pages/PlayRoom';
import { RequireSession, UserMenu } from './components/Account';
import { useAccount } from './api/account';
import { AuthPage } from './pages/AuthPage';
import { VersionTag } from './components/ui';

export function App() {
  // The demo stub has no sign-in and its user is an admin.
  const admin = useAccount().admin || !liveRooms;
  return (
    <div className="shell">
      <header className="topbar">
        <NavLink to="/" className="brand">
          <span className="brand-mark" aria-hidden>
            ✦
          </span>
          Constellation
        </NavLink>
        <nav className="topnav">
          <NavLink to="/" end>
            Rooms
          </NavLink>
          <NavLink to="/create">Create room</NavLink>
          <NavLink to="/games">Games</NavLink>
          {admin && <NavLink to="/admins">Admins</NavLink>}
          {/* Temporary shortcut to a seeded room's admin page while there is no host sign-in. */}
          {!liveRooms && (
            <NavLink to="/rooms/friday-7k2q/admin?key=demo-admin" className="nav-temp">
              Admin (demo)
            </NavLink>
          )}
        </nav>
        <UserMenu />
      </header>
      <main className="page">
        {!liveRooms && (
          <p className="callout warn" role="note">
            <strong>Demo data.</strong> Nothing on these pages is a real room: rooms, players, checks and activity are made up by the
            development stub. Set CONSTELLATION_ADMIN_URL to show a real server.
          </p>
        )}
        <Routes>
          <Route path="/" element={<RequireSession><Home /></RequireSession>} />
          <Route path="/login" element={<AuthPage mode="login" />} />
          <Route path="/signup" element={<AuthPage mode="signup" />} />
          <Route path="/create" element={<RequireSession><CreateRoom /></RequireSession>} />
          <Route path="/lobby/new" element={<RequireSession><NewLobby /></RequireSession>} />
          <Route path="/lobby/:id" element={<RequireSession><LobbyPage /></RequireSession>} />
          <Route path="/games" element={<RequireSession><Games /></RequireSession>} />
          <Route path="/games/:name" element={<RequireSession><GamePage /></RequireSession>} />
          <Route path="/admins" element={<RequireSession><Admins /></RequireSession>} />
          <Route path="/c/:code" element={<CodeRedirect />} />
          <Route path="/rooms/:id" element={<RequireSession><PlayRoom /></RequireSession>} />
          <Route path="/rooms/:id/admin" element={<RequireSession><AdminRoom /></RequireSession>} />
          <Route path="*" element={<NotFound />} />
        </Routes>
      </main>
      <VersionTag />
    </div>
  );
}
